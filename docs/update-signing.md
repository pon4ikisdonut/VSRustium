# Offline release signing

The editor currently offers a link to the official release. No project signing key has been enrolled. The owner must approve and independently distribute the first public key before publishing authenticated updates. This procedure neither installs software nor uploads files.

## Review the build

Use the same reviewed Git checkout as both packaging jobs. Confirm its full commit ID from a trusted release record, inspect the build logs and check the version and smoke-test results on both platforms. Record the highest stable version already approved for publication. Keep that record separately from downloaded files.

Copy the two CI artifacts into one new, private staging directory. Unpack only the outer CI containers. Keep the portable ZIP and both package archives intact. There must be exactly eight ordinary files, without links or extra directories.

| Input | Files |
| --- | --- |
| Windows | `vsrustium-X.Y.Z-windows-x86_64.zip` and the matching `.zip.sha256` |
| Linux | `vsr-app`, `vsrustium_X.Y.Z_amd64.deb`, `vsrustium-X.Y.Z-1-x86_64.pkg.tar.zst`, `vsrustium-X.Y.Z-x86_64.AppImage`, `PKGBUILD` and `SHA256SUMS` |

Perform the offline review on Linux with Python 3.11 or newer, Git, `desktop-file-utils` and `squashfs-tools`. Use the same Debian 12 versions of the packaging tools as the build job for a byte-identical AppImage comparison. Python 3.11–3.13 also need the `zstd` command. Python 3.14 includes a decoder. Signing, verification and the fixture tests require OpenSSL 3 with Ed25519 support. Use a trusted toolchain on PATH. Keep the staging directory unchanged during review.

Run the following commands from the checkout in a shell with `STAGE`, `SHA` and `PREVIOUS` set to the staging path, independently confirmed 40-character commit and previous stable version. Use plain versions such as `0.1.6`, without the tag prefix.

```sh
python3 -B scripts/update-manifest.py check "$STAGE" --commit "$SHA" --previous-version "$PREVIOUS"
```

This read-only check works before key enrollment. It validates the version in Cargo.toml and Cargo.lock, the two checksum files, the generated recipe, the archive layouts, PE and ELF architecture, the current CLI version banner, package metadata and the Debian glibc requirement. Both system packages must contain the same executable as the standalone file. The AppImage must start with the pinned [type 2 runtime](https://github.com/AppImage/type2-runtime/releases/tag/20251108). The checker rebuilds the full SquashFS payload from the standalone binary and the reviewed desktop files and licenses. It compares every byte without mounting the supplied image. The tool reads archive members as data and never runs the supplied binaries or the PKGBUILD.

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

For an independent check, transfer the ten public files to a separate trusted machine. Run `verify` there using the same reviewed checkout and recorded previous version. The verifier checks the signature and reconstructs the expected manifest byte for byte. Every accepted release must have a version strictly greater than the supplied previous version. The tool has no persistent release ledger. A stale value of `PREVIOUS` weakens replay protection.

Publish only after authorization. Keep publication credentials on a protected release job or a separate maintainer machine. Upload and recheck the eight payload and checksum files first, then `update-manifest.json.sig`, then `update-manifest.json`. Verify fresh downloads of all ten files and record the published SHA, version, pin and asset digests. Retain the previous known-good release. Never modify a published release in place to correct a broken build.

## Schema 1

The signature is the raw 64-byte Ed25519 signature over the exact manifest bytes. The manifest uses UTF-8 without BOM, compact JSON with sorted object keys, no insignificant whitespace and a single final LF. It is limited to 16 KiB.

The root members are `schema` (integer 1), `version` (stable X.Y.Z), `commit` (40 lowercase hexadecimal characters), `checksums_sha256` (the digest of the exact Linux SHA256SUMS bytes, including the PKGBUILD entry) and `assets`. Each entry contains `platform`, `arch`, `kind`, `runtime`, `name`, `size` in bytes and `sha256` in lowercase hex. Sizes range from 1 byte to 512 MiB. All five entries are required in the following order.

| Platform | Architecture | Kind | Runtime policy |
| --- | --- | --- | --- |
| windows | x86_64 | portable-zip | windows-10 |
| linux | x86_64 | standalone | glibc-2.36 |
| linux | x86_64 | deb | glibc-2.36 |
| linux | x86_64 | arch | glibc-2.36 |
| linux | x86_64 | appimage | glibc-2.36 |

The runtime fields are conservative compatibility floors for this build pipeline. System package dependencies and graphics requirements still apply. The Windows checksum sidecar must exactly match the signed ZIP digest and name.

## Check a downloaded release in the desktop client

Run `vsr-app --verify-update DIRECTORY` with a private, unchanged directory containing the ten files. The command uses the key compiled into the running client. It fails before reading any package when this build has no enrolled public key. There is no runtime key override.

The client verifies the detached signature with [ed25519-dalek](https://docs.rs/ed25519-dalek/2.2.0/ed25519_dalek/struct.VerifyingKey.html#method.verify_strict) before parsing the manifest. It then checks the exact target list, version against the running version, commit format, runtime declarations, lengths, digests, recipe binding and both checksum files. A successful result prints the version and commit. Compare the commit with a trusted release record. This command checks the distribution set, including files for other platforms. It does not inspect the host OS for compatibility, unpack archives, run code, install files or establish trust for subsequent file changes.

## Rotation, revocation and recovery

For planned rotation, authenticate the new public key independently and prepare a reviewed transition client before retiring the old key. Schema 1 supports a single pin. Clients that do not yet trust the new key need a separately verified upgrade. Keep the tool and client pins consistent for each signing operation.

If compromise is suspected, stop publication, revoke affected credentials, withdraw suspect releases and warn users through independently controlled channels. A compromised key cannot safely authorize its own replacement. Publish an independently verified recovery build with a new pin and a higher version. Recheck any installed files against a previously trusted release and preserve user settings and unsaved work during recovery. There is no remote revocation channel in this format.

## Test without a project key

```sh
python3 -B scripts/test-update-manifest.py -v
python3 -B scripts/test-update-manifest.py --fixture "$NEW_TEMP_DIRECTORY"
```

The optional export requires a fresh directory. It contains a disposable public `release-key.hex` next to `stage/` with ten inert test files. The private fixture key exists only in a temporary directory for the duration of generation. Defaults are version `0.2.0`, previous version `0.1.6` and commit `0123456789abcdef0123456789abcdef01234567`. Override them with `--version`, `--previous-version` and `--commit` for interoperability tests. Never publish fixture files or copy the fixture pin into a production build.
