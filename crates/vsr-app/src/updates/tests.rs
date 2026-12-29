mod files;

use super::policy::{check, Outcome, Platform, Request, DAY};
use super::transport::{Response, Transport};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::fs;
use vsr_core::AppPaths;
use vsr_workspace::FileLockGuard;

const NOW: u64 = 1710450000;
const INSTALLED: &str = "0.1.9";

#[test]
fn update_timer_does_not_spin_in_the_last_frame() {
    let ctx = egui::Context::default();
    let step = std::time::Duration::from_millis(1);
    for _ in 0..3 {
        let _ = ctx.run(Default::default(), |_| {});
    }
    for predicted_dt in [1.0 / 60.0, 1.0 / 144.0, 0.0] {
        let input = egui::RawInput { predicted_dt, ..Default::default() };
        let frame = ctx.run(input, |ctx| super::repaint_at_deadline(ctx, step));
        assert_eq!(frame.viewport_output[&egui::ViewportId::ROOT].repaint_delay, step);
    }
}

#[derive(Default)]
struct Fake {
    reply: Option<Response>,
    requests: Vec<Option<String>>,
}
impl Fake {
    fn send(&mut self, value: &Value) {
        self.reply =
            Some(Response::Ok(value.to_string().into_bytes(), Some("\"version-1\"".into())));
    }
}
impl Transport for Fake {
    fn get(&mut self, etag: Option<&str>, _now: u64) -> Result<Response> {
        self.requests.push(etag.map(str::to_owned));
        let Some(reply) = self.reply.take() else { bail!("Connection timed out") };
        Ok(reply)
    }
}

fn release(tag: &str) -> Value {
    let ver = tag.strip_prefix('v').unwrap_or(tag);
    json!({
        "tag_name": tag, "prerelease": false, "draft": false,
        "published_at": "2026-03-19T13:02:54Z",
        "html_url": "https://example.invalid",
        "body": "Hello\r\n[notes](file:///invalid) \u{202e}Ω",
        "assets": [
            {"name": format!("vsrustium-{ver}-windows-x86_64.zip"),"size":12345,"state":"uploaded"},
            {"name":"vsr-app","size":54321,"state":"uploaded"}
        ]
    })
}

fn profile() -> (tempfile::TempDir, AppPaths) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let paths =
        AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    paths.ensure_dirs().unwrap();
    (dir, paths)
}

fn run(p: &AppPaths, request: Request, now: u64, fake: &mut Fake) -> Outcome {
    check(p, request, now, INSTALLED, Platform::Windows, fake).unwrap().outcome
}

#[test]
fn semver_comparison_and_fixed_release_page() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    for tag in ["v0.1.8", "0.1.9"] {
        fake.send(&release(tag));
        assert!(matches!(run(&p, Request::Manual, NOW, &mut fake), Outcome::Current));
    }
    for tag in ["v0.1.10", "0.1.10"] {
        fake.send(&release(tag));
        let Outcome::Offered(o) = run(&p, Request::Manual, NOW, &mut fake) else {
            panic!("no offer")
        };
        assert_eq!(o.version, "0.1.10");
        assert_eq!(o.size, Some(12345));
        assert_eq!(
            o.release.url(),
            format!("https://github.com/pon4ikisdonut/VSRustium/releases/tag/{tag}")
        );
        assert_eq!(o.release.notes, "Hello\n[notes](file:///invalid) Ω");
    }
    fake.send(&release("v0.1.10"));
    let linux = check(&p, Request::Manual, NOW, INSTALLED, Platform::Linux, &mut fake).unwrap();
    assert!(matches!(linux.outcome, Outcome::Offered(ref o) if o.size == Some(54321)));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_system_offers_use_package_sizes_and_refresh_legacy_cache() -> Result<()> {
    use super::policy::{linux::Package, Download};
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    let mut asset = release("v0.2.3");
    asset["assets"].as_array_mut().unwrap().extend([
        json!({"name":"vsrustium_0.2.3_amd64.deb","size":34567,"state":"uploaded"}),
        json!({"name":"vsrustium-0.2.3-1-x86_64.pkg.tar.zst","size":76543,"state":"uploaded"}),
        json!({"name":"vsrustium-0.2.3-x86_64.AppImage","size":98765,"state":"uploaded"}),
        json!({"name":"vsrustium_0.2.2_amd64.deb","size":11,"state":"uploaded"}),
        json!({"name":"vsrustium-0.2.3-2-x86_64.pkg.tar.zst","size":22,"state":"uploaded"}),
    ]);
    fake.send(&asset);
    for (package, size) in [
        (Package::Deb, Some(34567)),
        (Package::Arch, Some(76543)),
        (Package::Image, Some(98765)),
        (Package::Unknown, None),
    ] {
        let target = Download::System(package);
        let report = check(&p, Request::Manual, NOW, INSTALLED, target, &mut fake)?;
        let Outcome::Offered(o) = report.outcome else { panic!("no Linux offer") };
        assert_eq!(o.download, target);
        assert_eq!(o.size, size);
        assert!(!o.pending);
        fake.reply = Some(Response::Unchanged);
    }
    assert_eq!(
        fake.requests,
        [
            None,
            Some("\"version-1\"".into()),
            Some("\"version-1\"".into()),
            Some("\"version-1\"".into())
        ]
    );
    run(&p, Request::Skip("0.2.3".into()), NOW, &mut fake);
    let path = p.data_dir.join("updates-v1/history.json");
    let mut history: Value = serde_json::from_slice(&fs::read(&path)?)?;
    history["cached"].as_object_mut().unwrap().remove("packages");
    fs::write(&path, history.to_string())?;
    fake.send(&asset);
    let report =
        check(&p, Request::Manual, NOW, INSTALLED, Download::System(Package::Arch), &mut fake)?;
    assert_eq!(fake.requests.last(), Some(&None));
    assert!(matches!(report.outcome, Outcome::Offered(o) if o.skipped && o.size == Some(76543)));
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn linux_system_offers_never_substitute_a_binary_for_a_missing_package() -> Result<()> {
    use super::policy::{linux::Package, Download};
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    for (package, name) in [
        (Package::Deb, "vsrustium_0.2.3_amd64.deb"),
        (Package::Arch, "vsrustium-0.2.3-1-x86_64.pkg.tar.zst"),
        (Package::Image, "vsrustium-0.2.3-x86_64.AppImage"),
    ] {
        let target = Download::System(package);
        let valid = json!({"name":name,"state":"uploaded","size":10});
        for entries in [
            json!([]),
            json!([valid, valid]),
            json!([{"name":name,"state":"new","size":10}]),
            json!([{"name":name,"state":"uploaded","size":0}]),
        ] {
            let mut r = release("v0.2.3");
            r["assets"].as_array_mut().unwrap().extend(entries.as_array().unwrap().clone());
            fake.send(&r);
            let manual = check(&p, Request::Manual, NOW, INSTALLED, target, &mut fake)?;
            assert!(matches!(manual.outcome, Outcome::Offered(o) if o.pending && o.size.is_none()));
            fake.reply = Some(Response::Unchanged);
            let auto = check(&p, Request::Automatic, NOW + 900, INSTALLED, target, &mut fake)?;
            assert!(matches!(auto.outcome, Outcome::Quiet));
            assert_eq!(auto.wait, 900);
        }
    }
    Ok(())
}

#[test]
fn mac_offers_match_the_build_architecture_even_after_a_304() -> Result<()> {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    let mut data = release("v0.2.3");
    data["assets"] = json!([
        {"name":"vsrustium-0.2.3-macos-arm64.zip","size":8596042,"state":"uploaded"},
        {"name":"vsrustium-0.2.3-macos-x86_64.zip","size":9181757,"state":"uploaded"},
        {"name":"vsrustium-0.2.3-macos-arm64.zip.sha256","size":98,"state":"uploaded"}
    ]);
    fake.send(&data);
    for (platform, size, label) in [
        (Platform::MacArm, 8596042, "macOS Apple Silicon ZIP"),
        (Platform::MacIntel, 9181757, "macOS Intel ZIP"),
    ] {
        let report = check(&p, Request::Manual, NOW, INSTALLED, platform, &mut fake)?;
        let Outcome::Offered(o) = report.outcome else { panic!("missing Mac offer") };
        assert_eq!(o.download.label(), label);
        assert_eq!(o.size, Some(size));
        assert!(!o.pending);
        fake.reply = Some(Response::Unchanged);
    }
    assert_eq!(fake.requests, [None, Some("\"version-1\"".into())]);
    Ok(())
}

#[test]
fn mac_ignores_wrong_stale_missing_or_ambiguous_bundles() -> Result<()> {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    let arm = json!({"name":"vsrustium-0.2.3-macos-arm64.zip","size":30,"state":"uploaded"});
    let mut data = release("0.2.3");
    for entries in [
        json!([{"name":"vsrustium-0.2.3-macos-x86_64.zip","size":50,"state":"uploaded"}]),
        json!([{"name":"vsrustium-0.2.2-macos-arm64.zip","size":40,"state":"uploaded"}]),
        json!([{"name":"vsrustium-0.2.3-macos-arm64.zip","size":40,"state":"new"}]),
        json!([{"name":"vsrustium-0.2.3-macos-arm64.zip","size":0,"state":"uploaded"}]),
        json!([arm, arm]),
    ] {
        data["assets"] = entries;
        fake.send(&data);
        let manual = check(&p, Request::Manual, NOW, INSTALLED, Platform::MacArm, &mut fake)?;
        assert_eq!(manual.wait, 900);
        assert!(matches!(manual.outcome, Outcome::Offered(ref o) if o.pending && o.size.is_none()));
        drop(manual);
        fake.reply = Some(Response::Unchanged);
        let auto =
            check(&p, Request::Automatic, NOW + 900, INSTALLED, Platform::MacArm, &mut fake)?;
        assert!(matches!(auto.outcome, Outcome::Quiet));
        assert_eq!(auto.wait, 900);
    }
    data["assets"] = json!([arm]);
    fake.send(&data);
    let auto = check(&p, Request::Automatic, NOW + 1800, INSTALLED, Platform::MacArm, &mut fake)?;
    assert!(matches!(auto.outcome, Outcome::Offered(o) if o.size == Some(30)));
    Ok(())
}

#[test]
fn mac_refreshes_pre_bundle_cache_without_forgetting_skip() -> Result<()> {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    let mut data = release("v0.2.3");
    fake.send(&data);
    assert!(matches!(run(&p, Request::Manual, NOW, &mut fake), Outcome::Offered(_)));
    run(&p, Request::Skip("0.2.3".into()), NOW, &mut fake);
    let path = p.data_dir.join("updates-v1/history.json");
    let mut history: Value = serde_json::from_slice(&fs::read(&path)?)?;
    history["cached"].as_object_mut().unwrap().remove("macos");
    fs::write(&path, history.to_string())?;
    data["assets"] = json!([
        {"name":"vsrustium-0.2.3-macos-x86_64.zip","size":42,"state":"uploaded"}
    ]);
    fake.send(&data);
    let report = check(&p, Request::Manual, NOW, INSTALLED, Platform::MacIntel, &mut fake)?;
    assert_eq!(fake.requests.last(), Some(&None));
    assert!(matches!(report.outcome, Outcome::Offered(o) if o.skipped && o.size == Some(42)));
    Ok(())
}

#[test]
fn rejects_prereleases_unpublished_invalid_and_malformed_replies() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    for tag in
        ["v0.1.10-rc.3", "v0.1.10+build", "v02.8.9", "vv1.0.0", "1.2", "../bad", "0.2.0#url", ""]
    {
        fake.send(&release(tag));
        assert!(matches!(run(&p, Request::Manual, NOW, &mut fake), Outcome::Failed(_)));
    }
    for field in ["draft", "prerelease", "published_at"] {
        let mut r = release("v1.0.0");
        r[field] = if field == "published_at" { Value::Null } else { json!(true) };
        fake.send(&r);
        assert!(matches!(run(&p, Request::Manual, NOW, &mut fake), Outcome::Failed(_)));
    }
    fake.reply = Some(Response::Ok(vec![0xff], None));
    assert!(matches!(run(&p, Request::Manual, NOW, &mut fake), Outcome::Failed(_)));
}

#[test]
fn rejects_build_metadata_in_a_revalidated_cache() {
    let (_dir, paths) = profile();
    let mut fake = Fake::default();
    fake.send(&release("v0.1.10"));
    assert!(matches!(run(&paths, Request::Manual, NOW, &mut fake), Outcome::Offered(_)));
    let history_path = paths.data_dir.join("updates-v1/history.json");
    let mut history: Value = serde_json::from_slice(&fs::read(&history_path).unwrap()).unwrap();
    history["cached"]["tag"] = json!("v0.1.10+build");
    fs::write(&history_path, history.to_string()).unwrap();

    fake.reply = Some(Response::Unchanged);
    let result = check(&paths, Request::Manual, NOW, INSTALLED, Platform::Windows, &mut fake);
    assert!(result.is_err());
    assert!(fake.requests.last().unwrap().is_some());
    let history: Value = serde_json::from_slice(&fs::read(history_path).unwrap()).unwrap();
    assert!(history["cached"].is_null());
}

#[test]
fn policy_is_user_only_and_fails_closed() {
    let (dir, p) = profile();
    let mut fake = Fake::default();
    fs::create_dir(dir.path().join(".vscode")).unwrap();
    fs::write(dir.path().join(".vscode/settings.json"), r#"{"update.mode":"default"}"#).unwrap();
    fs::write(p.settings_path(), "{ // user setting\n\"update.mode\": \"none\",}").unwrap();
    for request in [Request::Manual, Request::Automatic] {
        assert!(matches!(run(&p, request, NOW, &mut fake), Outcome::Disabled));
    }
    for bad in ["{", "[]", r#"{"update.mode":42}"#, r#"{"update.mode":"typo"}"#] {
        fs::write(p.settings_path(), bad).unwrap();
        assert!(check(&p, Request::Automatic, NOW, INSTALLED, Platform::Linux, &mut fake).is_err());
    }
    fs::write(p.settings_path(), r#"{"update.mode":"manual"}"#).unwrap();
    assert!(matches!(run(&p, Request::Automatic, NOW, &mut fake), Outcome::Disabled));
    assert!(fake.requests.is_empty());
    fake.send(&release("v0.1.10"));
    assert!(matches!(run(&p, Request::Manual, NOW, &mut fake), Outcome::Offered(_)));
}

#[test]
fn windows_coordinate_requests_and_offers_without_blocking() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    let guard =
        FileLockGuard::try_lock_exclusive(&p.data_dir.join("updates-v1/check.lock")).unwrap();
    assert!(matches!(run(&p, Request::Manual, NOW, &mut fake), Outcome::Busy));
    assert!(fake.requests.is_empty());
    drop(guard);
    fake.send(&release("v0.2.0"));
    let offer = run(&p, Request::Automatic, NOW, &mut fake);
    assert!(matches!(offer, Outcome::Offered(_)));
    assert!(matches!(run(&p, Request::Automatic, NOW + 3600, &mut fake), Outcome::Quiet));
    assert_eq!(fake.requests.len(), 1);
    fake.reply = Some(Response::Unchanged);
    assert!(matches!(run(&p, Request::Manual, NOW + 3600, &mut fake), Outcome::Busy));
    assert_eq!(fake.requests[1].as_deref(), Some("\"version-1\""));
    drop(offer);
    fake.reply = Some(Response::Unchanged);
    assert!(matches!(run(&p, Request::Manual, NOW + 3600, &mut fake), Outcome::Offered(_)));
}

#[test]
fn skip_is_scoped_to_one_version_and_manual_check_can_restore_it() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    fake.send(&release("v0.2.0"));
    assert!(matches!(run(&p, Request::Automatic, NOW, &mut fake), Outcome::Offered(_)));
    assert!(matches!(run(&p, Request::Skip("0.2.0".into()), NOW, &mut fake), Outcome::Saved));
    fake.reply = Some(Response::Unchanged);
    assert!(matches!(run(&p, Request::Automatic, NOW + DAY, &mut fake), Outcome::Quiet));
    fake.reply = Some(Response::Unchanged);
    assert!(matches!(run(&p,Request::Manual,NOW+DAY,&mut fake),Outcome::Offered(o) if o.skipped));
    run(&p, Request::Unskip("0.2.0".into()), NOW + DAY, &mut fake);
    fake.reply = Some(Response::Unchanged);
    assert!(matches!(run(&p,Request::Manual,NOW+DAY,&mut fake),Outcome::Offered(o) if !o.skipped));
    run(&p, Request::Skip("0.2.0".into()), NOW + DAY, &mut fake);
    fake.send(&release("v0.2.1"));
    assert!(
        matches!(run(&p,Request::Automatic,NOW+2*DAY,&mut fake),Outcome::Offered(o) if o.version=="0.2.1")
    );
}

#[test]
fn snooze_waits_for_a_day_and_rechecks_after_expiry() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    fake.send(&release("v0.1.10"));
    assert!(matches!(run(&p, Request::Automatic, NOW, &mut fake), Outcome::Offered(_)));
    run(&p, Request::Remind("0.1.10".into()), NOW, &mut fake);
    assert!(matches!(run(&p, Request::Automatic, NOW + DAY - 1, &mut fake), Outcome::Quiet));
    fake.reply = Some(Response::Unchanged);
    assert!(matches!(run(&p, Request::Automatic, NOW + DAY, &mut fake), Outcome::Offered(_)));
}

#[test]
fn missing_assets_retry_and_source_builds_do_not_require_a_download() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    let mut partial = release("v0.1.10");
    partial["assets"][0]["state"] = json!("new");
    fake.send(&partial);
    let response =
        check(&p, Request::Automatic, NOW, INSTALLED, Platform::Windows, &mut fake).unwrap();
    assert!(matches!(response.outcome, Outcome::Quiet));
    assert_eq!(response.wait, 900);
    fake.reply = Some(Response::Unchanged);
    assert!(matches!(run(&p,Request::Manual,NOW,&mut fake),Outcome::Offered(o) if o.pending));
    fake.send(&release("v0.1.10"));
    assert!(
        matches!(run(&p,Request::Automatic,NOW+900,&mut fake),Outcome::Offered(o) if !o.pending)
    );
    partial["assets"] = json!([]);
    fake.send(&partial);
    let report =
        check(&p, Request::Manual, NOW + 901, INSTALLED, Platform::Source, &mut fake).unwrap();
    assert!(matches!(report.outcome,Outcome::Offered(o) if !o.pending && o.size.is_none()));
}

#[test]
fn offline_and_rate_limits_do_not_spin_or_discard_preferences() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    assert!(matches!(run(&p, Request::Automatic, NOW, &mut fake), Outcome::Failed(_)));
    assert!(matches!(run(&p, Request::Automatic, NOW + 5, &mut fake), Outcome::Quiet));
    fake.reply = Some(Response::RateLimited(NOW + 7200));
    assert!(matches!(run(&p, Request::Manual, NOW + 10, &mut fake), Outcome::RateLimited));
    assert!(matches!(run(&p, Request::Manual, NOW + 7100, &mut fake), Outcome::RateLimited));
    assert_eq!(fake.requests.len(), 2);
    fake.reply = Some(Response::Unavailable);
    assert!(matches!(run(&p, Request::Automatic, NOW + 7200, &mut fake), Outcome::Unavailable));
    fake.reply = Some(Response::Unchanged);
    assert!(matches!(run(&p, Request::Manual, NOW + 7201, &mut fake), Outcome::Failed(_)));
}

#[test]
fn live_release_metadata_only_when_requested() -> Result<()> {
    if std::env::var_os("VSRUSTIUM_TEST_RELEASE_API").is_none() {
        return Ok(());
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let (_tx, cancel) = tokio::sync::oneshot::channel();
    let mut transport = super::transport::Github { runtime: runtime.handle().clone(), cancel };
    let (_dir, p) = profile();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let report = check(&p, Request::Manual, now, "0.0.0", Platform::Source, &mut transport)?;
    let Outcome::Offered(o) = report.outcome else {
        anyhow::bail!("Unexpected response: {:?}", report.outcome)
    };
    assert!(o
        .release
        .url()
        .starts_with("https://github.com/pon4ikisdonut/VSRustium/releases/tag/"));
    println!("Verified stable metadata for {}", o.version);
    Ok(())
}

#[test]
fn desktop_delay_and_manual_disabled_command_never_touch_the_network() {
    let (_dir, p) = profile();
    fs::write(p.settings_path(), r#"{"update.mode":"none"}"#).unwrap();
    let mut state =
        crate::VsrAppState::new_with_paths(None, crate::LogBuffer::default(), p).unwrap();
    let ctx = egui::Context::default();
    let mut controller = super::Controller::default();
    controller.update(&mut state, &ctx);
    assert!(controller.job.is_none() && controller.due.is_none());
    crate::actions::execute_command(&mut state, &ctx, "update.checkForUpdate");
    controller.update(&mut state, &ctx);
    let start = std::time::Instant::now();
    while controller.job.is_some() {
        assert!(start.elapsed().as_secs() < 5);
        std::thread::sleep(std::time::Duration::from_millis(5));
        controller.update(&mut state, &ctx);
    }
    assert!(!state.paths.data_dir.join("updates-v1").exists());
    assert!(controller.offer.is_none() && controller.due.is_none());
}

#[test]
fn manual_profiles_skip_desktop_timers_and_enabling_checks_restores_the_delay() {
    let (_dir, p) = profile();
    fs::write(p.settings_path(), r#"{"update.mode":"manual"}"#).unwrap();
    let mut state =
        crate::VsrAppState::new_with_paths(None, crate::LogBuffer::default(), p).unwrap();
    let ctx = egui::Context::default();
    let mut controller = super::Controller::default();
    controller.update(&mut state, &ctx);
    assert!(controller.job.is_none() && controller.due.is_none());
    for mode in [None, Some("default")] {
        state.settings.extra.remove("update.mode");
        if let Some(value) = mode {
            state.settings.extra.insert("update.mode".into(), value.into());
        }
        super::settings_changed(&ctx);
        controller.update(&mut state, &ctx);
        assert!(controller.job.is_none());
        assert!(controller.due.unwrap() > std::time::Instant::now());
        state.settings.extra.insert("update.mode".into(), "manual".into());
        controller.due = Some(std::time::Instant::now());
        controller.update(&mut state, &ctx);
        assert!(controller.job.is_none() && controller.due.is_none());
    }
}

#[test]
fn compact_notification_is_clickable_and_never_opens_links_from_notes() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    fake.send(&release("v0.1.10"));
    let Outcome::Offered(offer) = run(&p, Request::Manual, NOW, &mut fake) else {
        panic!("no offer")
    };
    let (action, _) = click_offer(&offer, "Skip This Version");
    assert!(matches!(action,super::Action::Save(Request::Skip(v)) if v=="0.1.10"));
}

#[test]
fn pending_mac_offer_retries_only_after_a_click() -> Result<()> {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    fake.send(&release("v0.2.3"));
    let report = check(&p, Request::Manual, NOW, INSTALLED, Platform::MacArm, &mut fake)?;
    let Outcome::Offered(o) = report.outcome else { panic!("no offer") };
    assert!(o.pending);
    let (action, ctx) = click_offer(&o, "Check Again");
    assert!(matches!(action, super::Action::None));
    assert_eq!(
        ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new("check-for-update"))),
        Some(true)
    );
    Ok(())
}

fn click_offer(offer: &super::policy::Offer, button: &str) -> (super::Action, egui::Context) {
    click_sized(offer, button, egui::vec2(640., 420.))
}

fn click_sized(
    offer: &super::policy::Offer,
    button: &str,
    size: egui::Vec2,
) -> (super::Action, egui::Context) {
    let palette = crate::theme::ThemePalette::from_theme(&vsr_config::find_theme("Dark Modern"));
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let mut notes = true;
    let mut draw = |events| {
        let mut action = super::Action::None;
        let frame = ctx.run(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ctx| {
                action = super::notification(
                    ctx,
                    &palette,
                    offer,
                    &mut notes,
                    true,
                    &super::compare::Comparison::Idle,
                );
            },
        );
        (frame, action)
    };
    draw(vec![]);
    let (frame, _) = draw(vec![]);
    let target = |label: &str| {
        frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let rect = t.visual_bounding_rect();
                    assert!(
                        screen.contains_rect(rect) && s.clip_rect.contains(rect.center()),
                        "{label} is clipped"
                    );
                    Some(rect.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    target("View Release");
    if !offer.pending {
        target("Remind Me Later");
    }
    let pos = target(button);
    draw(vec![egui::Event::PointerMoved(pos)]);
    let click = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    draw(vec![click(true)]);
    let (out, action) = draw(vec![click(false)]);
    if button == "Copy SHA-256" {
        assert!(
            matches!(out.platform_output.commands.as_slice(), [egui::OutputCommand::CopyText(text)] if *text==offer.comparison().unwrap().digest)
        );
    } else {
        assert!(out.platform_output.commands.is_empty());
    }
    (action, ctx)
}

#[test]
fn compare_file_uses_only_the_offered_artifact_and_handles_old_304_caches() -> Result<()> {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    let mut data = release("v0.1.10");
    data["assets"][0]["digest"] = json!(format!("sha256:{}", "a".repeat(64)));
    data["assets"][1]["digest"] = json!(format!("sha256:{}", "b".repeat(64)));
    data["assets"][0]["browser_download_url"] = json!("https://example.invalid/never-use-this");
    fake.send(&data);
    {
        let Outcome::Offered(o) = run(&p, Request::Manual, NOW, &mut fake) else {
            panic!("no offer")
        };
        let expected = o.comparison().unwrap();
        assert_eq!(expected.size, 12345);
        assert_eq!(expected.name, "vsrustium-0.1.10-windows-x86_64.zip");
        assert_eq!(expected.digest, "a".repeat(64));
        let (action, _) = click_offer(&o, "Compare File…");
        assert!(matches!(action,super::Action::Compare(v) if v==expected));
        click_offer(&o, "Copy SHA-256");
        let (action, _) = click_sized(&o, "Skip This Version", egui::vec2(346., 268.));
        assert!(matches!(action, super::Action::Save(Request::Skip(_))));
    }
    let path = p.data_dir.join("updates-v1/history.json");
    let mut cache: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert!(!cache.to_string().contains("example.invalid"));
    fake.reply = Some(Response::Unchanged);
    {
        let Outcome::Offered(o) =
            check(&p, Request::Manual, NOW + 1, INSTALLED, Platform::Linux, &mut fake)?.outcome
        else {
            panic!("no offer")
        };
        let expected = o.comparison().unwrap();
        assert_eq!(expected.name, "vsr-app");
        assert_eq!(expected.size, 54321);
        assert_eq!(expected.digest, "b".repeat(64));
    }
    cache["cached"]["checksums"]["vsr-app"] = json!("not a digest");
    fs::write(&path, serde_json::to_vec(&cache)?)?;
    fake.reply = Some(Response::Unchanged);
    {
        let Outcome::Offered(o) =
            check(&p, Request::Manual, NOW + 2, INSTALLED, Platform::Linux, &mut fake)?.outcome
        else {
            panic!("no offer")
        };
        assert!(o.comparison().is_none());
    }
    cache["cached"].as_object_mut().unwrap().remove("checksums");
    fs::write(&path, serde_json::to_vec(&cache)?)?;
    fake.send(&data);
    let Outcome::Offered(o) = run(&p, Request::Manual, NOW + 3, &mut fake) else {
        panic!("no offer")
    };
    assert!(o.comparison().is_some() && fake.requests.last() == Some(&None));
    Ok(())
}

#[test]
fn compare_file_cannot_use_an_ambiguous_or_malformed_github_digest() {
    let (_dir, p) = profile();
    let mut fake = Fake::default();
    let mut data = release("v0.1.10");
    for digest in [
        Value::Null,
        json!(123),
        json!(""),
        json!("sha256:0123"),
        json!(format!("sha256:{}", "G".repeat(64))),
        json!(format!("sha256:{}\n", "1".repeat(64))),
        json!(format!("md5:{}", "b".repeat(64))),
    ] {
        data["assets"][0]["digest"] = digest;
        fake.send(&data);
        let Outcome::Offered(o) = run(&p, Request::Manual, NOW, &mut fake) else {
            panic!("no offer")
        };
        assert!(!o.pending && o.size == Some(12345) && o.comparison().is_none());
    }
    data["assets"][0]["digest"] = json!(format!("sha256:{}", "d".repeat(64)));
    let duplicate = data["assets"][0].clone();
    data["assets"].as_array_mut().unwrap().push(duplicate);
    fake.send(&data);
    let Outcome::Offered(o) = run(&p, Request::Manual, NOW, &mut fake) else { panic!("no offer") };
    assert!(o.pending && o.comparison().is_none());
}

#[test]
fn stale_rate_limits_recover_for_manual_and_automatic_checks() {
    for (last, until) in [(NOW + 60, NOW + 7200), (NOW - 60, NOW + DAY + 1), (NOW, u64::MAX)] {
        for request in [Request::Manual, Request::Automatic] {
            let (_dir, p) = profile();
            let dir = p.data_dir.join("updates-v1");
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join("history.json");
            let old = json!({"last_check": last, "limited_until": until, "next_check": until,
                             "skipped": "0.1.10"});
            fs::write(&path, old.to_string()).unwrap();
            let mut fake = Fake { reply: Some(Response::Unavailable), ..Default::default() };
            assert!(matches!(run(&p, request, NOW, &mut fake), Outcome::Unavailable));
            assert_eq!(fake.requests.len(), 1);
            let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(saved["limited_until"], 0);
            assert_eq!(saved["skipped"], "0.1.10");
            assert!(matches!(run(&p, Request::Automatic, NOW + 1, &mut fake), Outcome::Quiet));
        }
    }
}

#[cfg(unix)]
#[test]
fn update_state_directory_starts_private() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, p) = profile();
    run(&p, Request::Remind("0.2.0".into()), NOW, &mut Fake::default());
    let meta = fs::metadata(p.data_dir.join("updates-v1")).unwrap();
    assert_eq!(meta.permissions().mode() & 0o077, 0);
}
