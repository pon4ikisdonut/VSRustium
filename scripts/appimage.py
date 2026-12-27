#!/usr/bin/env python3
"""Build or audit the Linux x86_64 AppImage without executing its contents."""

import argparse
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from release import ROOT, release_version

# AppImage/type2-runtime release 20251108, upstream commit dd6cebe.
RUNTIME_SIZE = 944632
RUNTIME_SHA256 = "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
LICENSE_SHA256 = "aa154fc9070614bbe7921f89db11efd1dba7a1f3a41685958110e2230f9c0ca1"
LINUX = ROOT / "packaging/linux"


def name(version):
    return f"vsrustium-{version}-x86_64.AppImage"


def runtime_header(stream):
    header = stream.read(RUNTIME_SIZE)
    if len(header) != RUNTIME_SIZE or hashlib.sha256(header).hexdigest() != RUNTIME_SHA256:
        raise ValueError("AppImage runtime differs from the pinned release")
    return header


def text(source):
    # Assets must be identical for a Git archive and a checkout using autocrlf.
    return source.read_bytes().replace(b"\r\n", b"\n")


@contextmanager
def filesystem(binary):
    with tempfile.TemporaryDirectory(prefix="vsrustium-appdir-") as tmp:
        root = Path(tmp) / "AppDir"
        root.mkdir()
        root.chmod(0o755)
        executable = root / "AppRun"
        shutil.copyfile(binary, executable)
        executable.chmod(0o755)
        notice = text(LINUX / "LICENSE-AppImage")
        if hashlib.sha256(notice).hexdigest() != LICENSE_SHA256:
            raise ValueError("Unexpected AppImage runtime license")
        files = {
            "vsrustium.desktop": text(LINUX / "vsrustium.desktop").replace(b"Exec=vsr-app ", b"Exec=AppRun "),
            "vsrustium.svg": text(LINUX / "vsrustium.svg"),
            ".DirIcon": text(LINUX / "vsrustium.svg"),
            "LICENSE": text(ROOT / "LICENSE"),
            "LICENSE-AppImage": notice,
        }
        for item in ("LICENSE-vscode", "LICENSE-codicons", "LICENSE-seti", "NOTICE.md"):
            files[item] = text(ROOT / "crates/vsr-app/assets" / item)
        for filename, contents in sorted(files.items()):
            path = root / filename
            path.write_bytes(contents)
            path.chmod(0o644)
        subprocess.run(["desktop-file-validate", root / "vsrustium.desktop"], check=True, timeout=30)
        payload = Path(tmp) / "payload.squashfs"
        # Fixed timestamps, metadata and ordering let the offline signer compare
        # bytes without mounting or extracting an untrusted input filesystem.
        env = os.environ.copy()
        env.pop("SOURCE_DATE_EPOCH", None)
        env["LC_ALL"] = "C"
        subprocess.run(["mksquashfs", root, payload, "-noappend", "-all-root", "-no-xattrs",
                        "-no-exports", "-no-progress", "-quiet", "-comp", "gzip", "-reproducible",
                        "-processors", "2", "-mkfs-time", "0", "-all-time", "0"],
                       check=True, timeout=180, env=env)
        yield payload


def build(destination, binary, runtime):
    with runtime.open("rb") as stream:
        header = runtime_header(stream)
        if stream.read(1):
            raise ValueError("AppImage runtime has trailing bytes")
    with filesystem(binary) as payload, payload.open("rb") as data, destination.open("xb") as output:
        output.write(header)
        shutil.copyfileobj(data, output)
    destination.chmod(0o755)


def check(image, binary):
    with image.open("rb") as stream:
        runtime_header(stream)
        with filesystem(binary) as payload, payload.open("rb") as expected:
            while chunk := expected.read(1024 * 1024):
                if stream.read(len(chunk)) != chunk:
                    raise ValueError("AppImage payload differs from the reproducible build")
            if stream.read(1):
                raise ValueError("AppImage contains trailing data")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("--runtime", type=Path, help="Create a new AppImage with this pinned runtime")
    args = parser.parse_args()
    image = args.release / name(release_version(ROOT))
    binary = args.release / "vsr-app"
    if args.runtime:
        build(image, binary, args.runtime)
    check(image, binary)
    print(f"AppImage matches the runtime, desktop files, licenses and standalone binary: {image.name}")
