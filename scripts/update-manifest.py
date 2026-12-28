#!/usr/bin/env python3
"""Offline VSRustium artifact checks and detached release signatures. See docs/update-signing.md."""

import argparse
import contextlib
import gzip
import hashlib
import json
from pathlib import Path
import re
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile

import appimage
import macos_bundle
from release import ROOT, SEMVER, release_version

MANIFEST = "update-manifest.json"
SIGNATURE = MANIFEST + ".sig"
PIN = "crates/vsr-app/src/updates/release-key.hex"
# RFC 8410 SubjectPublicKeyInfo prefix for a raw 32-byte Ed25519 public key.
ED25519_SPKI = bytes.fromhex("302a300506032b6570032100")
MIB = 1024 * 1024
MAX_ASSET = 512 * MIB
LICENSES = {"LICENSE-codicons", "LICENSE-seti", "LICENSE-vscode", "NOTICE.md"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def version_tuple(text):
    require(len(text) <= 62 and SEMVER.fullmatch(text), "Expected stable X.Y.Z")
    parts = tuple(map(int, text.split(".")))
    require(max(parts) < 2**64, "Version number outside SemVer range")
    return parts


def targets(version):
    return [
        ("windows", "portable-zip", f"vsrustium-{version}-windows-x86_64.zip", "windows-10"),
        ("linux", "standalone", "vsr-app", "glibc-2.36"),
        ("linux", "deb", f"vsrustium_{version}_amd64.deb", "glibc-2.36"),
        ("linux", "arch", f"vsrustium-{version}-1-x86_64.pkg.tar.zst", "glibc-2.36"),
        ("linux", "appimage", appimage.name(version), "glibc-2.36"),
    ]


def mac_targets(version):
    # Never infer the schema from the set of downloaded files. In particular,
    # dropping both Mac archives cannot turn a new release into a legacy one.
    if version_tuple(version) < (0, 2, 3):
        return {}
    return {f"vsrustium-{version}-macos-{arch}.zip": arch for arch in macos_bundle.TARGETS}


def regular(path, maximum):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1
            and not getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT,
            f"Expected an ordinary file: {path.name}")
    require(0 < info.st_size <= maximum, f"Invalid file size: {path.name}")
    return info.st_size


def small(path, maximum):
    length = regular(path, maximum)
    with path.open("rb") as stream:
        data = stream.read(maximum + 1)
    require(len(data) == length, f"File changed: {path.name}")
    return data


def digest(stream, version=None, windows=False):
    """Hash the bytes and check the current CLI banner without executing the program."""
    sha = hashlib.sha256()
    banner = f"VSRustium {version}\n".encode()
    found = version is None
    tail = b""
    size = 0
    while block := stream.read(MIB):
        if not size and version:
            if windows:
                offset = int.from_bytes(block[60:64], "little")
                require(block.startswith(b"MZ") and block[offset:offset + 6] == b"PE\0\0\x64\x86"
                        and block[offset + 24:offset + 26] == b"\x0b\x02", "Expected PE32+ AMD64")
            else:
                require(block.startswith(b"\x7fELF\x02\x01\x01") and block[18:20] == b"\x3e\0"
                        and block[16:18] in (b"\x02\0", b"\x03\0"), "Expected ELF64 x86_64")
        size += len(block)
        require(size <= MAX_ASSET, "Artifact exceeds limit")
        sha.update(block)
        if not found:
            found = banner in tail + block
            tail = block[-len(banner):]
    require(found, "Missing expected VSRustium version banner")
    return sha.hexdigest()


def check_zip(path, version):
    expected = LICENSES | {"vsr-app.exe", "LICENSE", "CHANGELOG.md", "README.md"}
    with zipfile.ZipFile(path) as archive:
        names = archive.namelist()
        require(len(names) == len(expected) and set(names) == expected, "Unexpected ZIP members")
        require(sum(f.file_size for f in archive.infolist()) <= MAX_ASSET, "Oversized ZIP")
        for entry in archive.infolist():
            require(stat.S_IFMT(entry.external_attr >> 16) in (0, stat.S_IFREG)
                    and not entry.flag_bits & 1 and entry.file_size > 0, "Invalid ZIP member")
            with archive.open(entry) as stream:
                if entry.filename == "vsr-app.exe":
                    digest(stream, version, windows=True)
                else:
                    digest(stream)  # Consume to EOF so zipfile checks the CRC.


class Limited:
    """Stop a stream at the end of an ar member or a decompressed size budget."""

    def __init__(self, stream, remaining):
        self.stream = stream
        self.remaining = remaining

    def read(self, size=-1):
        data = self.stream.read(self.remaining if size < 0 else min(size, self.remaining))
        self.remaining -= len(data)
        return data


def tar_payload(stream, kind, expected_hash=None):
    """Read only the known metadata and binary. No files or links are extracted to disk."""
    control = kind == "control"
    metadata = "control" if control else ".PKGINFO"
    docs = "doc" if kind == "deb" else "licenses"
    allowed = {"usr/bin/vsr-app", "usr/share/applications/vsrustium.desktop",
               "usr/share/icons/hicolor/scalable/apps/vsrustium.svg"}
    allowed.update(f"usr/share/{docs}/vsrustium/{name}" for name in LICENSES | {"copyright"})
    if kind == "arch":
        allowed.update({".PKGINFO", ".BUILDINFO", ".MTREE"})
    if control:
        allowed = {"control"}
    budget = Limited(stream, MIB if control else MAX_ASSET)
    seen = set()
    fields = []
    with tarfile.open(fileobj=budget, mode="r|") as archive:
        for index, entry in enumerate(archive):
            name = entry.name.removeprefix("./")
            require(index < 128 and ".." not in name.split("/") and not name.startswith("/"),
                    "Invalid tar path or too many members")
            if entry.isdir():
                continue
            require(entry.isreg() and not entry.sparse and name in allowed and name not in seen
                    and 0 < entry.size <= MAX_ASSET, f"Invalid {kind} member")
            seen.add(name)
            if name == metadata:
                require(entry.size <= 65536, "Oversized package metadata")
                fields = archive.extractfile(entry).read().decode("utf-8").splitlines()
            elif name == "usr/bin/vsr-app":
                require(entry.mode & 0o111 and digest(archive.extractfile(entry)) == expected_hash,
                        f"{kind} executable differs from standalone")
    require(seen == allowed, f"Missing {kind} members")
    # Consume compressed footers, including the subprocess pipe when running zstd.
    while data := budget.read(65536):
        require(not data.strip(b"\0"), "Unexpected data after tar archive")
    require(budget.remaining > 0, "Decompressed archive exceeds limit")
    return fields


def field(lines, key):
    values = [line[len(key):] for line in lines if line.startswith(key)]
    require(len(values) == 1, f"Missing or duplicate metadata field: {key}")
    return values[0]


def check_deb(path, version, expected_hash):
    # package-deb.py emits precisely these three ordinary GNU ar members.
    with path.open("rb") as stream:
        require(stream.read(8) == b"!<arch>\n", "Expected Debian ar archive")
        for name in ("debian-binary", "control.tar.gz", "data.tar.gz"):
            header = stream.read(60)
            require(header[:16].rstrip().rstrip(b"/") == name.encode() and header[58:] == b"\x60\n",
                    "Unexpected Debian member")
            size = int(header[48:58])
            require(0 < size <= MAX_ASSET, "Invalid Debian member size")
            if name == "debian-binary":
                require(size == 4 and stream.read(size) == b"2.0\n", "Invalid Debian package")
            else:
                member = Limited(stream, size)
                with gzip.GzipFile(fileobj=member) as payload:
                    if name == "control.tar.gz":
                        fields = tar_payload(payload, "control")
                        require(field(fields, "Package: ") == "vsrustium"
                                and field(fields, "Version: ") == version
                                and field(fields, "Architecture: ") == "amd64",
                                "Unexpected Debian package identity")
                        runtime = re.match(r"libc6 \(>= ([0-9]+)\.([0-9]+)(?:\.([0-9]+))?\)(?:,|$)",
                                           field(fields, "Depends: "))
                        require(runtime and tuple(int(part or "0") for part in runtime.groups()) <= (2, 36, 0),
                                "Unsupported Debian glibc requirement")
                    else:
                        tar_payload(payload, "deb", expected_hash)
                require(member.remaining == 0, "Truncated Debian member")
            if size % 2:
                require(stream.read(1) == b"\n", "Invalid ar padding")
        require(not stream.read(1), "Trailing Debian members")


@contextlib.contextmanager
def zstd_reader(path):
    if sys.version_info >= (3, 14):
        from compression import zstd
        with zstd.open(path, "rb", options={zstd.DecompressionParameter.window_log_max: 27}) as f:
            yield f
    else:
        with subprocess.Popen(["zstd", "-qdc", "--memory=128MB", "--", str(path)],
                              stdout=subprocess.PIPE) as child:
            try:
                yield child.stdout
                require(child.wait(timeout=30) == 0, "Invalid Arch compression")
            finally:
                if child.poll() is None:
                    child.kill()


def check_arch(path, version, expected_hash):
    with zstd_reader(path) as stream:
        fields = tar_payload(stream, "arch", expected_hash)
    require(field(fields, "pkgname = ") == "vsrustium"
            and field(fields, "pkgver = ") == version + "-1"
            and field(fields, "arch = ") == "x86_64", "Unexpected Arch package identity")


def recipe(version, deb_hash):
    source = (ROOT / "packaging/arch/PKGBUILD").read_text(encoding="utf-8")
    for key, value in [("pkgver", version), ("pkgrel", "1"), ("sha256sums", f"('{deb_hash}')")]:
        source, count = re.subn(rf"^{key}=.*$", f"{key}={value}", source, flags=re.MULTILINE)
        require(count == 1, "Unexpected PKGBUILD template")
    return source.encode("utf-8")


def audit(stage, version, commit, previous, signed=False):
    require(version_tuple(version) > version_tuple(previous), "Rejecting replay or downgrade")
    require(re.fullmatch("[0-9a-f]{40}", commit) and commit != "0" * 40, "Invalid commit")
    files = targets(version)
    win, linux, deb, arch, image = [name for _, _, name, _ in files]
    expected = {win, linux, deb, arch, image, "PKGBUILD", "SHA256SUMS", win + ".sha256"}
    macs = mac_targets(version)
    for name in macs:
        expected.update({name, name + ".sha256"})
        files.append(("macos", "app-zip", name, macos_bundle.RUNTIME))
    if signed:
        expected.update({MANIFEST, SIGNATURE})
    require({p.name for p in stage.iterdir()} == expected, "Unexpected or missing release files")
    assets = []
    sums = {}
    for platform, kind, name, runtime in files:
        path = stage / name
        size = regular(path, MAX_ASSET)
        with path.open("rb") as stream:
            sums[name] = digest(stream, version if name == linux else None)
            require(stream.tell() == size, f"File changed: {name}")
        assets.append(dict(platform=platform, arch=macs.get(name, "x86_64"), kind=kind, name=name,
                           size=size, sha256=sums[name], runtime=runtime))

    build = small(stage / "PKGBUILD", 65536)
    require(build == recipe(version, sums[deb]), "PKGBUILD differs from the release recipe")
    sums["PKGBUILD"] = hashlib.sha256(build).hexdigest()
    windows_check = f"{sums[win]}  {win}\n".encode()
    require(small(stage / (win + ".sha256"), 1024) == windows_check, "Windows checksum mismatch")
    for name in macs:
        require(small(stage / (name + ".sha256"), 1024) == f"{sums[name]}  {name}\n".encode(),
                "macOS checksum mismatch")
    checksums = "".join(f"{sums[n]}  {n}\n" for n in (linux, deb, arch, image, "PKGBUILD")).encode()
    require(small(stage / "SHA256SUMS", 4096) == checksums, "Linux checksum mismatch")
    manifest = dict(schema=2 if macs else 1, version=version, commit=commit, assets=assets,
                    checksums_sha256=hashlib.sha256(checksums).hexdigest())
    message = json.dumps(manifest, separators=(",", ":"), sort_keys=True).encode() + b"\n"
    require(len(message) <= 16384, "Oversized manifest")
    if signed:
        # Compare exact expected bytes instead of interpreting untrusted JSON.
        require(small(stage / MANIFEST, 16384) == message, "Manifest does not match this build")
    check_zip(stage / win, version)
    for name, cpu in macs.items():
        macos_bundle.check(stage / name, version, cpu, MAX_ASSET)
    check_deb(stage / deb, version, sums[linux])
    check_arch(stage / arch, version, sums[linux])
    appimage.check(stage / image, stage / linux)
    return message


def signature(message, pin, *, key=None, detached=None):
    """Sign if requested, then verify the exact bytes against the independent pin."""
    require(re.fullmatch(b"[0-9a-f]{64}", pin), "Missing or invalid release key pin")
    require(subprocess.check_output(["openssl", "version"]).startswith(b"OpenSSL 3."),
            "OpenSSL 3 required")
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        public, source, sig = root / "key.der", root / "message", root / "signature"
        public.write_bytes(ED25519_SPKI + bytes.fromhex(pin.decode()))
        source.write_bytes(message)
        cmd = ["openssl", "pkeyutl", "-rawin", "-in", source]
        if key is not None:
            require(key.is_absolute() and not key.resolve().is_relative_to(ROOT),
                    "Use an absolute signing key path outside the checkout")
            regular(key, 65536)
            subprocess.run([*cmd, "-sign", "-inkey", key, "-out", sig], check=True)
            detached = small(sig, 64)
        else:
            sig.write_bytes(detached)
        require(len(detached) == 64, "Expected a raw Ed25519 signature")
        result = subprocess.run([*cmd, "-verify", "-pubin", "-inkey", public, "-keyform", "DER",
                                 "-sigfile", sig], capture_output=True)
        require(result.returncode == 0, "Ed25519 signature verification failed")
        return detached


def sign(stage, version, commit, previous, pin, key):
    require(not key.resolve().is_relative_to(stage.resolve()), "Signing key inside release")
    message = audit(stage, version, commit, previous)
    detached = signature(message, pin, key=key)
    require(message == audit(stage, version, commit, previous), "Staging changed while signing")
    # Exclusive creation prevents overwriting a previous release or following links.
    for name, data in ((SIGNATURE, detached), (MANIFEST, message)):
        with (stage / name).open("xb") as stream:
            stream.write(data)


def verify(stage, version, commit, previous, pin):
    message = small(stage / MANIFEST, 16384)
    signature(message, pin, detached=small(stage / SIGNATURE, 64))
    expected = audit(stage, version, commit, previous, signed=True)
    require(expected == message, "Signed manifest differs from the verified release")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "sign", "verify"))
    parser.add_argument("stage", type=Path)
    parser.add_argument("--commit", required=True, help="Independently reviewed release SHA")
    parser.add_argument("--previous-version", required=True, help="Last trusted stable X.Y.Z")
    parser.add_argument("--signing-key", type=Path, help="Absolute path to an external PEM key")
    args = parser.parse_args()
    require((args.action == "sign") == bool(args.signing_key), "Only sign requires --signing-key")
    git = ["git", "--no-replace-objects", "-C", ROOT]
    head = subprocess.check_output([*git, "rev-parse", "--verify", "HEAD"]).decode().strip()
    require(args.commit == head, "Checkout differs from the approved commit")
    # A Windows worktree checked from WSL may have CRLF even for a clean checkout.
    diff = subprocess.run([*git, "diff", "--quiet", "--no-ext-diff", "--ignore-cr-at-eol",
                           "HEAD", "--", "Cargo.toml", "Cargo.lock", "packaging/arch/PKGBUILD",
                           "scripts/release.py", "scripts/update-manifest.py", "scripts/appimage.py",
                           "scripts/macos_bundle.py", "scripts/package-macos.sh",
                           "packaging/linux", "crates/vsr-app/assets", "LICENSE", PIN])
    require(diff.returncode == 0, "Release inputs differ from the reviewed checkout")
    version = release_version(ROOT)
    stage = args.stage.absolute()
    info = stage.lstat()
    require(stat.S_ISDIR(info.st_mode)
            and not getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT,
            "Expected a regular staging directory")
    params = (stage, version, head, args.previous_version)
    if args.action == "check":
        audit(*params)
        print(f"Checked unsigned payloads for {version} at {head}. Publisher unverified.")
        return
    pin = subprocess.check_output([*git, "show", f"{head}:{PIN}"]).rstrip(b"\r\n")
    if args.action == "sign":
        sign(*params, pin, args.signing_key)
    else:
        verify(*params, pin)
    print(f"Verified Ed25519 signature and payloads for {version} at {head}.")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as exc:
        raise SystemExit(f"Release check failed in {exc.cmd[0]} (exit {exc.returncode})") from None
    except (ValueError, OSError, EOFError, tarfile.TarError, zipfile.BadZipFile) as exc:
        raise SystemExit(f"Release check failed: {exc}") from None
