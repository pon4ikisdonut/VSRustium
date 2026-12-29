use super::*;
use crate::updates::policy::Platform;

#[test]
fn key_must_be_independent_and_well_formed() {
    let empty = tempfile::tempdir().unwrap();
    assert!(verify(empty.path(), "\n", "0.1.6").unwrap_err().to_string().contains("no enrolled"));
    for invalid in ["x".to_string(), "F".repeat(64), "0".repeat(64), " ".repeat(64)] {
        assert!(release_key(&invalid).is_err());
    }
    if !PIN.trim().is_empty() {
        release_key(PIN).expect("The release pin in this commit must be a valid public key");
    }
}

fn canonical(value: &Manifest) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap();
    bytes.push(b'\n');
    bytes
}

fn legacy_catalog() -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&serde_json::json!({
        "assets": [
            {"arch":"x86_64","kind":"portable-zip","name":"vsrustium-0.2.0-windows-x86_64.zip","platform":"windows","runtime":"windows-10","sha256":"1".repeat(64),"size":123},
            {"arch":"x86_64","kind":"standalone","name":"vsr-app","platform":"linux","runtime":"glibc-2.36","sha256":"2".repeat(64),"size":999},
            {"arch":"x86_64","kind":"deb","name":"vsrustium_0.2.0_amd64.deb","platform":"linux","runtime":"glibc-2.36","sha256":"3".repeat(64),"size":12},
            {"arch":"x86_64","kind":"arch","name":"vsrustium-0.2.0-1-x86_64.pkg.tar.zst","platform":"linux","runtime":"glibc-2.36","sha256":"4".repeat(64),"size":100},
            {"arch":"x86_64","kind":"appimage","name":"vsrustium-0.2.0-x86_64.AppImage","platform":"linux","runtime":"glibc-2.36","sha256":"5".repeat(64),"size":200}
        ],
        "checksums_sha256":"a".repeat(64),"commit":"b".repeat(40),"schema":1,"version":"0.2.0"
    }))?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn mac_asset(arch: &str) -> Asset {
    Asset {
        arch: arch.into(),
        kind: "app-zip".into(),
        name: format!("vsrustium-0.2.3-macos-{arch}.zip"),
        platform: "macos".into(),
        runtime: "macos-11.0".into(),
        sha256: "6".repeat(64),
        size: 345,
    }
}

#[test]
fn schema_requires_exact_targets_and_a_new_stable_version() -> Result<()> {
    let bytes = legacy_catalog()?;
    let installed = "0.1.6";
    let expected = parse(&bytes, installed)?;
    assert_eq!(canonical(&expected), bytes);
    assert!(parse(&bytes, "0.2.0").is_err());
    assert!(parse(&bytes, "0.3.0").is_err());
    assert!(parse(&bytes[..bytes.len() - 1], installed).is_err());
    let invalid: &[fn(&mut Manifest)] = &[
        |m| m.schema = 2,
        |m| m.version = "0.2.0-alpha".into(),
        |m| m.version = "0.2.0+build".into(),
        |m| m.commit = "0".repeat(40),
        |m| m.assets.swap(1, 2),
        |m| m.assets[1].runtime = "glibc-2.40".into(),
        |m| m.assets[2].name = "../escape".into(),
        |m| m.assets[0].arch = "aarch64".into(),
        |m| m.assets[3].size = MAX_ASSET + 1,
        |m| m.assets[4].name = "unrecognized.AppImage".into(),
        |m| m.assets[1].size = 0,
        |m| m.assets[0].sha256 = "A".repeat(64),
    ];
    for mutate in invalid {
        let mut m = parse(&bytes, installed)?;
        mutate(&mut m);
        assert!(parse(&canonical(&m), installed).is_err());
    }
    let newer = String::from_utf8(bytes)?.replace("0.2.0", "0.2.3");
    let mut m: Manifest = serde_json::from_str(&newer)?;
    // Neither a legacy schema nor an incomplete new schema can omit macOS.
    assert!(parse(&canonical(&m), installed).is_err());
    m.schema = 2;
    for arch in ["arm64", "x86_64"] {
        assert!(parse(&canonical(&m), installed).is_err());
        m.assets.push(mac_asset(arch));
    }
    let complete = canonical(&m);
    parse(&complete, installed)?;
    let invalid: &[fn(&mut Manifest)] = &[
        |m| m.schema = 1,
        |m| m.assets.swap(5, 6),
        |m| m.assets[5].arch = "x86_64".into(),
        |m| m.assets[6].kind = "portable-zip".into(),
        |m| m.assets[6].runtime = "macos-13.0".into(),
        |m| m.assets[5].name = m.assets[6].name.clone(),
        |m| m.assets[5].platform = "linux".into(),
        |m| m.assets[6].size = 0,
    ];
    for mutate in invalid {
        let mut m = parse(&complete, installed)?;
        mutate(&mut m);
        assert!(parse(&canonical(&m), installed).is_err());
    }
    Ok(())
}

#[test]
fn update_channel_selects_one_build_and_compares_runtime_numerically() -> Result<()> {
    let legacy = legacy_catalog()?;
    let catalog = || parse(&legacy, "0.1.6").map(|m| m.assets);
    for channel in ["standalone", "deb", "arch", "appimage"] {
        for version in ["glibc-2.36", "glibc-2.37", "glibc-2.100"] {
            let target = UpdateTarget::parse(channel, version)?;
            assert_eq!(target.select(catalog()?, Platform::Linux)?.kind, channel);
            assert!(target.select(catalog()?, Platform::Windows).is_err());
            assert!(target.select(catalog()?, Platform::Source).is_err());
        }
        for version in ["glibc-2.9", "glibc-2.35", "glibc-1.99"] {
            assert!(UpdateTarget::parse(channel, version)?
                .select(catalog()?, Platform::Linux)
                .is_err());
        }
    }
    let windows = |version| {
        UpdateTarget::parse("portable-zip", version)?.select(catalog()?, Platform::Windows)
    };
    assert!(windows("windows-9").is_err());
    assert_eq!(windows("windows-10")?.kind, "portable-zip");
    assert_eq!(windows("windows-11")?.runtime, "windows-10");

    let apple = UpdateTarget::parse("app-zip", "macos-11.0")?;
    assert!(apple.select(catalog()?, Platform::MacArm).is_err());
    let both = || vec![mac_asset("arm64"), mac_asset("x86_64")];
    assert_eq!(apple.select(both(), Platform::MacArm)?.arch, "arm64");
    assert_eq!(apple.select(both(), Platform::MacIntel)?.arch, "x86_64");
    assert!(apple.select(vec![mac_asset("arm64")], Platform::MacIntel).is_err());
    assert!(apple.select(vec![mac_asset("arm64"), mac_asset("arm64")], Platform::MacArm).is_err());
    assert!(UpdateTarget::parse("app-zip", "macos-10.15")?
        .select(both(), Platform::MacIntel)
        .is_err());
    assert_eq!(
        UpdateTarget::parse("app-zip", "macos-15.1")?.select(both(), Platform::MacArm)?.arch,
        "arm64"
    );
    Ok(())
}

#[test]
fn update_channel_rejects_unknown_and_ambiguous_runtime_claims() {
    for (channel, runtime) in [
        ("auto", "glibc-2.36"),
        ("deb ", "glibc-2.36"),
        ("../deb", "glibc-2.36"),
        ("deb", "musl-2.36"),
        ("arch", "linux-6.1"),
        ("app-zip", "macos-11"),
        ("app-zip", "windows-11"),
        ("portable-zip", "windows-10.0"),
        ("portable-zip", "windows-11\n"),
        ("deb", "glibc-2.036"),
        ("deb", "glibc-2.36.1"),
        ("deb", "glibc-+2.36"),
        ("deb", "glibc-2.65536"),
        ("deb", "glibc-2."),
        ("deb", "glibc-2.36-rc1"),
    ] {
        assert!(UpdateTarget::parse(channel, runtime).is_err(), "{channel} {runtime:?}");
    }
}

// CI prepares a fresh, inert fixture with OpenSSL. A test key is never compiled
// into a production binary or read by the public command.
#[test]
fn openssl_interoperability_and_tampered_files_when_requested() -> Result<()> {
    for (variable, expected) in [
        ("VSRUSTIUM_TEST_MANIFEST_FIXTURE", "0.2.0"),
        ("VSRUSTIUM_TEST_MANIFEST_MAC_FIXTURE", "0.2.3"),
    ] {
        if let Some(fixture) = std::env::var_os(variable) {
            check_fixture(Path::new(&fixture), expected)?;
        }
    }
    Ok(())
}

fn check_fixture(fixture: &Path, expected: &str) -> Result<()> {
    let pin = fs::read_to_string(fixture.join("release-key.hex"))?;
    let source = fixture.join("stage");
    let installed = "0.1.6";
    let (version, commit) = verify(&source, &pin, installed)?;
    check_host_runtime(&source, &pin, installed, expected)?;
    check_single_download(&source, &pin, installed)?;
    assert_eq!(version, expected);
    assert_eq!(commit, "0123456789abcdef0123456789abcdef01234567");
    assert!(verify(&source, &pin, &version).is_err());
    assert!(verify_update(&source).is_err());
    let scratch = tempfile::tempdir()?;
    let dir = scratch.path();
    for item in fs::read_dir(&source)? {
        let item = item?;
        fs::copy(item.path(), dir.join(item.file_name()))?;
    }
    verify(dir, &pin, installed)?;
    for item in fs::read_dir(dir)? {
        let path = item?.path();
        let mut bytes = fs::read(&path)?;
        bytes[0] ^= 1;
        fs::write(&path, &bytes)?;
        assert!(verify(dir, &pin, installed).is_err(), "{}", path.display());
        bytes[0] ^= 1;
        fs::write(&path, &bytes)?;
    }
    fs::write(dir.join("extra.txt"), b"extra")?;
    assert!(verify(dir, &pin, installed).is_err());
    fs::remove_file(dir.join("extra.txt"))?;
    let linux = dir.join("vsr-app");
    fs::remove_file(&linux)?;
    assert!(verify(dir, &pin, installed).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source.join("vsr-app").canonicalize()?, &linux)?;
        assert!(verify(dir, &pin, installed).is_err());
        fs::remove_file(&linux)?;
    }
    fs::copy(source.join("vsr-app"), &linux)?;
    fs::write(dir.join(MANIFEST), vec![0; 16385])?;
    assert!(verify(dir, &pin, installed).is_err());
    Ok(())
}

#[test]
fn host_runtime_requires_the_enrolled_key_before_probing() -> Result<()> {
    let channel = UpdateChannel::parse("deb")?;
    let dir = tempfile::tempdir()?;
    for key in ["", "not a public key"] {
        let error = channel
            .verify_with(dir.path(), key, "0.1.6", Platform::Linux, || panic!("unexpected probe"))
            .unwrap_err();
        assert!(error.to_string().contains("key"));
    }
    if PIN.trim().is_empty() {
        assert!(channel.verify_host(dir.path()).unwrap_err().to_string().contains("no enrolled"));
    }
    Ok(())
}

fn check_host_runtime(source: &Path, pin: &str, installed: &str, version: &str) -> Result<()> {
    let channel = UpdateChannel::parse("deb")?;
    let check = |value: &str| {
        channel.verify_with(source, pin, installed, Platform::Linux, || Ok(value.to_owned()))
    };
    for valid in ["glibc-2.36", "glibc-2.100"] {
        let (report, detected) = check(valid)?;
        assert_eq!(report.kind, "deb");
        assert_eq!(report.runtime, "glibc-2.36");
        assert_eq!(detected, valid);
    }
    for invalid in ["glibc-2.35", "glibc-2.9", "macos-14.0", ""] {
        assert!(check(invalid).is_err(), "{invalid}");
    }
    let error = channel
        .verify_with(source, pin, installed, Platform::Linux, || anyhow::bail!("unavailable"))
        .unwrap_err();
    assert!(error.to_string().contains("--verify-update-package"));
    let never = || -> Result<String> { panic!("unexpected runtime probe") };
    assert!(channel.verify_with(source, pin, installed, Platform::Windows, never).is_err());
    assert!(channel.verify_with(source, pin, version, Platform::Linux, never).is_err());
    let portable = UpdateChannel::parse("portable-zip")?;
    assert!(portable.verify_with(source, pin, installed, Platform::Linux, never).is_err());
    assert!(portable.verify_with(source, pin, version, Platform::Windows, never).is_err());
    let windows = |value: &str| {
        portable.verify_with(source, pin, installed, Platform::Windows, || Ok(value.to_owned()))
    };
    for valid in ["windows-10", "windows-11"] {
        let (report, detected) = windows(valid)?;
        assert_eq!(report.kind, "portable-zip");
        assert_eq!(report.runtime, "windows-10");
        assert_eq!(detected, valid);
    }
    for invalid in ["windows-9", "windows-10.0", "glibc-2.36", ""] {
        assert!(windows(invalid).is_err(), "{invalid}");
    }
    let mac = UpdateChannel::parse("app-zip")?;
    if version == "0.2.3" {
        for build in [Platform::MacArm, Platform::MacIntel] {
            let (report, _) =
                mac.verify_with(source, pin, installed, build, || Ok("macos-11.0".into()))?;
            assert_eq!(report.kind, "app-zip");
            assert!(mac
                .verify_with(source, pin, installed, build, || Ok("macos-10.15".into()))
                .is_err());
        }
    } else {
        assert!(mac.verify_with(source, pin, installed, Platform::MacArm, never).is_err());
    }
    Ok(())
}

#[test]
fn single_download_never_uses_an_adjacent_public_key() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("release-key.hex"), "0".repeat(64))?;
    fs::write(dir.path().join("vsr-app"), b"inert")?;
    let error =
        package::verify(&dir.path().join("vsr-app"), "", "0.1.6", Platform::Linux).unwrap_err();
    assert!(error.to_string().contains("no enrolled"));
    let target = UpdateTarget::parse("standalone", "glibc-2.36")?;
    let error = target.verify_with(dir.path(), "", "0.1.6", Platform::Linux).unwrap_err();
    assert!(error.to_string().contains("no enrolled"));
    if PIN.trim().is_empty() {
        assert!(target.verify_package(dir.path()).unwrap_err().to_string().contains("no enrolled"));
    }
    Ok(())
}

fn check_single_download(source: &Path, pin: &str, installed: &str) -> Result<()> {
    let manifest = authenticate(source, pin, installed)?;
    for item in &manifest.assets {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path().join("Package Ω");
        fs::create_dir(&root)?;
        for name in [MANIFEST, SIGNATURE, &item.name] {
            fs::copy(source.join(name), root.join(name))?;
        }
        let path = root.join(&item.name);
        let target = match (item.platform.as_str(), item.arch.as_str()) {
            ("linux", "x86_64") => Platform::Linux,
            ("windows", "x86_64") => Platform::Windows,
            ("macos", "arm64") => Platform::MacArm,
            ("macos", "x86_64") => Platform::MacIntel,
            _ => panic!("unrecognized test target"),
        };
        let report = package::verify(&path, pin, installed, target)?;
        let channel = UpdateTarget::parse(&item.kind, &item.runtime)?;
        let selected = channel.verify_with(&root, pin, installed, target)?;
        assert_eq!(selected.name, item.name);
        assert_eq!(selected.sha256, item.sha256);
        assert!(channel.verify_with(&root, pin, &report.version, target).is_err());
        assert!(channel.verify_package(&root).is_err());
        if item.kind == "standalone" {
            let deb = UpdateTarget::parse("deb", "glibc-2.36")?;
            assert!(deb.verify_with(&root, pin, installed, target).is_err());
            assert_eq!(deb.verify_with(source, pin, installed, target)?.kind, "deb");
            let old = UpdateTarget::parse("standalone", "glibc-2.35")?;
            assert!(old.verify_with(&root, pin, installed, target).is_err());
        }
        assert_eq!(report.name, item.name);
        assert_eq!(report.version, manifest.version);
        assert_eq!(report.commit, manifest.commit);
        assert_eq!(report.size, item.size);
        assert_eq!(report.kind, item.kind);
        assert_eq!(report.runtime, item.runtime);
        assert_eq!(report.sha256, item.sha256);
        assert!(verify(&root, pin, installed).is_err());
        assert!(package::verify(&path, pin, &report.version, target).is_err());
        assert!(verify_update_asset(&path).is_err());
        for platform in [
            Platform::Windows,
            Platform::Linux,
            Platform::MacArm,
            Platform::MacIntel,
            Platform::Source,
        ] {
            if platform != target {
                assert!(package::verify(&path, pin, installed, platform).is_err());
                assert!(channel.verify_with(&root, pin, installed, platform).is_err());
            }
        }
        let renamed = root.join("renamed");
        fs::copy(&path, &renamed)?;
        assert!(package::verify(&renamed, pin, installed, target).is_err());
        // Unrelated files in a Downloads folder are never part of this check.
        package::verify(&path, pin, installed, target)?;
        for name in [SIGNATURE, MANIFEST, &item.name] {
            let original = fs::read(root.join(name))?;
            let mut changed = original.clone();
            changed[0] ^= 1;
            fs::write(root.join(name), changed)?;
            let host = UpdateChannel::parse(&item.kind)?;
            assert!(host
                .verify_with(&root, pin, installed, target, || panic!("unauthenticated probe"))
                .is_err());
            assert!(package::verify(&path, pin, installed, target).is_err());
            assert!(channel.verify_with(&root, pin, installed, target).is_err());
            fs::write(root.join(name), &original[1..])?;
            assert!(package::verify(&path, pin, installed, target).is_err());
            fs::remove_file(root.join(name))?;
            assert!(package::verify(&path, pin, installed, target).is_err());
            assert!(channel.verify_with(&root, pin, installed, target).is_err());
            fs::write(root.join(name), original)?;
        }
        #[cfg(unix)]
        {
            fs::remove_file(&path)?;
            std::os::unix::fs::symlink(&renamed, &path)?;
            assert!(package::verify(&path, pin, installed, target).is_err());
            assert!(channel.verify_with(&root, pin, installed, target).is_err());
            fs::remove_file(&path)?;
            fs::hard_link(&renamed, &path)?;
            assert!(package::verify(&path, pin, installed, target).is_err());
            assert!(channel.verify_with(&root, pin, installed, target).is_err());
        }
    }
    Ok(())
}
