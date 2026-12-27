#!/usr/bin/env python3
"""Read the checked-in release version and pin the Arch recipe to the final .deb."""

import hashlib
import os
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SEMVER = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}")


def release_version(root: Path, tag: str | None = None) -> str:
    workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    version = workspace["workspace"]["package"]["version"]
    if not SEMVER.fullmatch(version):
        raise ValueError(f"Expected a stable X.Y.Z version, got {version!r}")
    lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
    versions = [p["version"] for p in lock["package"] if p["name"] == "vsr-app"]
    if versions != [version]:
        raise ValueError(f"Cargo.lock vsr-app version differs from {version}")
    if tag is not None and tag != f"v{version}":
        raise ValueError(f"Tag {tag!r} does not match v{version}")
    return version


def arch_recipe(root: Path, output: Path, version: str) -> None:
    deb = output / f"vsrustium_{version}_amd64.deb"
    if not deb.is_file() or deb.stat().st_size == 0:
        raise ValueError(f"Missing or empty Debian package: {deb}")
    with deb.open("rb") as package:
        checksum = hashlib.file_digest(package, "sha256").hexdigest()
    original = root / "packaging/arch/PKGBUILD"
    recipe = original.read_text(encoding="utf-8")
    # Keep the published recipe in the repository untouched. Each CI artifact
    # supplies a recipe for that particular .deb, even before a stable release.
    for pattern, replacement in [
        (r"^pkgver=.*$", f"pkgver={version}"),
        (r"^pkgrel=.*$", "pkgrel=1"),
        (r"^sha256sums=.*$", f"sha256sums=('{checksum}')"),
    ]:
        recipe, count = re.subn(pattern, replacement, recipe, flags=re.MULTILINE)
        if count != 1:
            raise ValueError(f"Expected exactly one {pattern} line in PKGBUILD")
    destination = output / "PKGBUILD"
    if destination.resolve() == original.resolve():
        raise ValueError("Choose a staging directory outside packaging/arch")
    destination.write_text(recipe, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    tag = os.environ.get("GITHUB_REF_NAME", "") if os.getenv("GITHUB_REF_TYPE") == "tag" else None
    version = release_version(ROOT, tag)
    if sys.argv[1:] == ["version"]:
        print(version)
    elif len(sys.argv) == 3 and sys.argv[1] == "arch":
        arch_recipe(ROOT, Path(sys.argv[2]), version)
    else:
        raise SystemExit("Usage: release.py version | release.py arch OUTPUT_DIR")
