# Offline release signing

The editor currently offers a link to the official release. No project signing key has been enrolled. The owner must approve and independently distribute the first public key before publishing authenticated updates. This procedure neither installs software nor uploads files.

## Review the build

Use the same reviewed commit for the Windows, Linux and macOS builds. Confirm its full ID from a trusted release record. Inspect the logs, including which targets actually ran the version and smoke checks. Keep a separate record of the highest stable version approved for publication.

For versions from 0.2.3 onward, copy the contents of all three CI artifacts into a new private staging directory. Unpack only the outer CI containers. Move the two Mac ZIPs and their checksum files out of the architecture subdirectories. Keep every distribution archive intact. The staging root must contain exactly twelve ordinary files, with no links or directories.

| Input | Files |
| --- | --- |
| Windows | `vsrustium-X.Y.Z-windows-x86_64.zip` and the matching `.zip.sha256` |
| Linux | `vsr-app`, `vsrustium_X.Y.Z_amd64.deb`, `vsrustium-X.Y.Z-1-x86_64.pkg.tar.zst`, `vsrustium-X.Y.Z-x86_64.AppImage`, `PKGBUILD` and `SHA256SUMS` |
| macOS | `vsrustium-X.Y.Z-macos-arm64.zip`, `vsrustium-X.Y.Z-macos-x86_64.zip` and both matching `.zip.sha256` files |

Perform the offline review on Linux with Python 3.11 or newer, Git, `desktop-file-utils` and `squashfs-tools`. Use the same Debian 12 versions of the packaging tools as the build job for a byte-identical AppImage comparison. Python 3.11–3.13 also need the `zstd` command. Python 3.14 includes a decoder. Signing, verification and the fixture tests require OpenSSL 3 with Ed25519 support. Use a trusted toolchain on PATH. Keep the staging directory unchanged during review.

Run the following commands from the checkout in a shell with `STAGE`, `SHA` and `PREVIOUS` set to the staging path, independently confirmed 40-character commit and previous stable version. Use plain versions such as `0.1.6`, without the tag prefix.

```sh
python3 -B scripts/update-manifest.py check "$STAGE" --commit "$SHA" --previous-version "$PREVIOUS"
```

This read-only check works before key enrollment. It compares Cargo.toml with Cargo.lock, verifies the release recipe and all checksum files, checks the PE, ELF and Mach-O architectures and version banners, validates package layouts and Debian runtime requirements, and reproduces the AppImage payload. It never runs a downloaded executable or the PKGBUILD.

For each Mac ZIP, the checker inspects the exact app layout, file types and permissions, Info.plist identity and versions, license resources, deployment target and embedded signature bounds. On the Mac builder, check the extracted app with `codesign --verify --strict` and `lipo -archs` as in [package-macos.sh](../scripts/package-macos.sh). Record separate runtime results for Intel and Apple Silicon. Ad hoc signing provides no publisher identity or Apple notarization.

Checksums and embedded version strings cannot establish which source was built or who built it. The signer must independently reconcile both job SHAs, the exact files and the release record. A change to packaging, runtime policy or the CLI banner can require a corresponding checker update.

## Enroll a public key

1. The project owner controls a dedicated Ed25519 private key outside the source tree and release files, ideally offline. Do not store private key material, passphrases or publication credentials in the client, Git history, logs, test fixtures or general CI jobs.
2. Verify the public key with the maintainer over a separately authenticated channel. Commit only the raw 32-byte public key encoded as 64 lowercase hex characters in `crates/vsr-app/src/updates/release-key.hex`. A trailing line ending is allowed. Review the key change independently. The signing tool reads the pin from the approved commit. Missing or empty pins prevent signing and verification.
3. Distribute the first trusted client through an independently verified channel. Never accept a replacement key from a workspace or an update response. Keep the verified public key fingerprint with the release record.

## Sign and verify

Use an isolated signing machine after the review. Set `KEY` to the absolute path of the owner's external PEM key. Enter any passphrase directly in the trusted OpenSSL prompt. The tool verifies the resulting signature against the approved public key, audits the inputs again and creates the detached signature first and the manifest last. Existing output files block another signing attempt. After an interruption, start with a clean staging directory and repeat the review.

```sh
python3 -B scripts/update-manifest.py sign "$STAGE" --commit "$SHA" --previous-version "$PREVIOUS" --signing-key "$KEY"
python3 -B scripts/update-manifest.py verify "$STAGE" --commit "$SHA" --previous-version "$PREVIOUS"
```

For an independent check, transfer the fourteen public files to a separate trusted machine. Run `verify` there using the same reviewed checkout and recorded previous version. The verifier checks the signature and reconstructs the expected manifest byte for byte. Every accepted release must have a version strictly greater than the supplied previous version. The tool has no persistent release ledger. A stale value of `PREVIOUS` weakens replay protection.

Publish only after authorization. Keep publication credentials on a protected release job or a separate maintainer machine. Upload and recheck the twelve payload and checksum files first, then `update-manifest.json.sig`, then `update-manifest.json`. Verify fresh downloads of all fourteen files and record the published SHA, version, pin and asset digests. Retain the previous known-good release. Never modify a published release in place to correct a broken build.

## Manifest formats

Version 0.2.3 introduced Mac bundles. The offline tools require schema 2 from that version onward. A missing Mac build fails the review. Legacy fixtures for earlier versions use schema 1 with eight inputs, ten files after signing, and the first five targets in the table. The version selects the format. No signing key was enrolled in the published 0.2.3 build.

The signature is the raw 64-byte Ed25519 signature over the exact manifest bytes. The manifest uses UTF-8 without BOM, compact JSON with sorted object keys, no insignificant whitespace and a single final LF. It is limited to 16 KiB.

The root members are `schema` (integer 2 for current builds), `version` (stable X.Y.Z), `commit` (40 lowercase hexadecimal characters), `checksums_sha256` (the digest of the exact Linux SHA256SUMS bytes, including the PKGBUILD entry) and `assets`. Each entry contains `platform`, `arch`, `kind`, `runtime`, `name`, `size` in bytes and `sha256` in lowercase hex. Sizes range from 1 byte to 512 MiB. All seven entries are required in the following order.

| Platform | Architecture | Kind | Runtime policy |
| --- | --- | --- | --- |
| windows | x86_64 | portable-zip | windows-10 |
| linux | x86_64 | standalone | glibc-2.36 |
| linux | x86_64 | deb | glibc-2.36 |
| linux | x86_64 | arch | glibc-2.36 |
| linux | x86_64 | appimage | glibc-2.36 |
| macos | arm64 | app-zip | macos-11.0 |
| macos | x86_64 | app-zip | macos-11.0 |

The runtime fields record the build policy. The checker accepts a macOS deployment target up to 11.0 for each architecture. These checks do not establish compatibility with a particular OS installation. System package dependencies and graphics requirements still apply. Each ZIP must have a checksum sidecar matching its signed digest and exact filename.

## Check a downloaded release in the desktop client

Run `vsr-app --verify-update DIRECTORY` with a private, unchanged directory containing all fourteen files. The command uses the key compiled into the running client. It fails before reading any package when this build has no enrolled public key. There is no runtime key override.

The client verifies the detached signature with [ed25519-dalek](https://docs.rs/ed25519-dalek/2.2.0/ed25519_dalek/struct.VerifyingKey.html#method.verify_strict) before parsing the manifest. It then checks the exact target list, version against the running version, commit format, runtime declarations, lengths, digests, recipe binding and both checksum files. A successful result prints the version and commit. Compare the commit with a trusted release record. This command checks the distribution set, including files for other platforms. It does not inspect the host OS for compatibility, unpack archives, run code, install files or establish trust for subsequent file changes.

### Verify a single local package on dev

Use `vsr-app --verify-update-asset FILE` when checking just the package for the running build. Keep its exact release filename. Put `update-manifest.json` and `update-manifest.json.sig` in the same private directory. The client authenticates the manifest against its compiled key, checks the complete signed target list and requires a newer release. It then checks the named package's OS, architecture, size and SHA-256. A renamed download, a symlink, an altered file or a package for a different build fails verification. The empty development pin rejects this command too.

The result describes the bytes just read. With `--verify-update-asset`, the package type and runtime requirements are advisory. Repeat verification before any later use. For release publication, keep the full-directory audit above.

### Windows ZIP inspection on dev

The client hashes the exact in-memory byte snapshot that it inspects. The signed catalog and expected asset digest must pass first. The portable ZIP limit is 64 MiB with at most 512 MiB of decoded data. The current packager produces a flat ZIP32 with eight files. The verifier checks the local and central records for exact paths, sizes, flags, CRC and non-overlapping offsets. It accepts Stored and Deflate. Comments, extra fields, descriptors, symlinks, duplicate names and unexpected entries are refused.

The executable check covers the PE32+ AMD64 markers and the exact version banner. It does not certify that the application runs. No archive member is written to disk. When changing the packager, run `VSRUSTIUM_TEST_WINDOWS_ZIP=/absolute/path/to/vsrustium-0.2.3-windows-x86_64.zip cargo test -p vsr-app --lib --locked portable_inspects_published_windows_zip_when_requested` with the actual version in the filename. This opt-in test checks structure only. It never enrolls a trust key.

### Select a local package by channel and runtime on dev

Use `vsr-app --verify-update-package DIRECTORY CHANNEL RUNTIME` to check which package matches a specific installation. Supply the actual runtime separately. Keep the two signed metadata files and the selected download in the same private directory. The client uses its own build OS and CPU. It authenticates the entire catalog before opening the matching package, compares the declared runtime with the signed minimum numerically and checks the package bytes. A missing, ambiguous or incompatible match fails without trying another channel.

| Running build | Example command |
| --- | --- |
| Windows x64 | `vsr-app --verify-update-package Downloads portable-zip windows-10` |
| Linux x86_64 | `vsr-app --verify-update-package Downloads deb glibc-2.36` |
| macOS Intel or Apple Silicon | `vsr-app --verify-update-package Downloads app-zip macos-11.0` |

Linux also accepts `standalone`, `arch` and `appimage`. Supply a glibc version, independent of the kernel or distribution version. Version components use decimal digits without leading zeros.

On dev, `vsr-app --verify-update-host DIRECTORY CHANNEL` performs the same package check and measures the local runtime. The channel is still an explicit argument. Examples include `vsr-app --verify-update-host Downloads deb` on Linux x86_64 GNU and `vsr-app --verify-update-host Downloads app-zip` on macOS. After authenticating the manifest and package, the verifier uses `/usr/bin/getconf GNU_LIBC_VERSION` or `/usr/bin/sw_vers -productVersion`. An absent, untrusted or unrecognized tool fails the check.

For Windows x64, use `vsr-app --verify-update-host Downloads portable-zip`. After authentication and the archive check, the client queries the system with `windows-version`. The verifier accepts NT 10.0 client builds 10240–19045 as Windows 10 and 22000–65535 as Windows 11 with service pack zero. It rejects server editions, gaps between the ranges and unknown families. These rules compare runtime families only. They do not determine the installation channel, operating system support lifecycle or suitability for replacement.

The check covers the minimum runtime declared in the manifest. Installation ownership, authorization to replace files and additional library dependencies remain separate questions. None of these commands extracts, executes or installs the downloaded application. Until the maintainer enrolls a reviewed project key, all four reject the request before probing the host.

### Linux download hints on dev

The release notification uses a separate, advisory check on Linux x86_64. The `Update offer` line in `--smoke-test` shows this choice offline. The client matches the live executable to `/usr/bin/vsr-app` and checks for either the Debian package file list or the current Arch package record and file list. Conflicting, missing or unsafe records leave the system package unconfirmed. For `AppRun` it checks the running file, adjacent desktop entry and bundled license. The program ignores `APPIMAGE`, `APPDIR` and shell commands.

The hint selects a name and byte count from release metadata. A missing upload stays pending. A regular binary elsewhere keeps the standalone offer. These checks never select a verifier channel, grant permission to run an installer or prove that a publisher is trusted.

## Rotation, revocation and recovery

For planned rotation, authenticate the new public key independently and prepare a reviewed transition client before retiring the old key. Both schemas use the same single pin. Clients that do not yet trust the new key need a separately verified upgrade. Keep the tool and client pins consistent for each signing operation.

If compromise is suspected, stop publication, revoke affected credentials, withdraw suspect releases and warn users through independently controlled channels. A compromised key cannot safely authorize its own replacement. Publish an independently verified recovery build with a new pin and a higher version. Recheck any installed files against a previously trusted release and preserve user settings and unsaved work during recovery. There is no remote revocation channel in this format.

## Test without a project key

```sh
python3 -B scripts/test-update-manifest.py -v
python3 -B scripts/test-update-manifest.py --fixture "$NEW_TEMP_DIRECTORY"
python3 -B scripts/test-update-manifest.py --fixture "$MAC_TEMP_DIRECTORY" --version 0.2.3 --previous-version 0.2.2
VSRUSTIUM_TEST_MANIFEST_FIXTURE="$NEW_TEMP_DIRECTORY" VSRUSTIUM_TEST_MANIFEST_MAC_FIXTURE="$MAC_TEMP_DIRECTORY" cargo test --locked -p vsr-app --lib updates::manifest::
```

Each export requires a fresh directory. It contains a disposable public `release-key.hex` next to `stage/` with ten legacy files or fourteen files including the Mac fixtures. The private fixture key exists only in a temporary directory for the duration of generation. Defaults are version `0.2.0`, previous version `0.1.6` and commit `0123456789abcdef0123456789abcdef01234567`. Override them with `--version`, `--previous-version` and `--commit` for interoperability tests. Never publish fixture files or copy the fixture pin into a production build.
