#!/usr/bin/env python3
"""Bump the workspace patch version in Cargo.toml.

Reads the workspace root Cargo.toml, increments the patch component of
[workspace.package].version, writes the file back, and prints the new
version to stdout. Crate manifests use ``version.workspace = true`` and
are left untouched — only the workspace root Cargo.toml is modified.

Usage (from repo root):
    python3 scripts/bump-version.py

Prints the new version (e.g. ``0.1.1``) to stdout on success.
Exits non-zero with an error message on stderr on failure.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

_VERSION_RE = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")


def _find_workspace_root(start: Path) -> Path:
    """Walk up from *start* looking for a Cargo.toml containing [workspace]."""
    current = start.resolve()
    for candidate in [current, *current.parents]:
        cargo_toml = candidate / "Cargo.toml"
        if cargo_toml.is_file():
            try:
                if "[workspace]" in cargo_toml.read_text(encoding="utf-8"):
                    return candidate
            except OSError:
                continue
    return current


def _parse_semver(version: str) -> tuple[int, int, int]:
    """Validate and split a strict X.Y.Z numeric semver string."""
    match = _VERSION_RE.match(version.strip())
    if not match:
        raise ValueError(
            f"invalid semver {version!r}: expected numeric X.Y.Z (e.g. 0.1.0)"
        )
    return int(match.group(1)), int(match.group(2)), int(match.group(3))


def bump_patch(cargo_toml: Path) -> str:
    """Increment the patch version in [workspace.package]; return new version."""
    content = cargo_toml.read_text(encoding="utf-8")
    lines = content.splitlines(keepends=True)

    in_workspace_package = False
    version_idx = -1
    current_version = ""

    for i, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            if in_workspace_package:
                break  # left the [workspace.package] section
            in_workspace_package = stripped[1:-1].strip() == "workspace.package"
            continue
        if in_workspace_package and re.match(r"^\s*version\s*=", line):
            m = re.search(r'"([^"]+)"', line)
            if m:
                version_idx = i
                current_version = m.group(1)
                break

    if version_idx == -1:
        raise ValueError(
            "could not find 'version' in [workspace.package] section of Cargo.toml"
        )

    major, minor, patch = _parse_semver(current_version)
    new_version = f"{major}.{minor}.{patch + 1}"

    # Replace only the quoted version string, preserving all other formatting.
    lines[version_idx] = re.sub(
        r'"[^"]*"', f'"{new_version}"', lines[version_idx], count=1
    )

    cargo_toml.write_text("".join(lines), encoding="utf-8")
    return new_version


def main() -> int:
    root = _find_workspace_root(Path.cwd())
    cargo_toml = root / "Cargo.toml"
    if not cargo_toml.is_file():
        print(f"error: no Cargo.toml found from {Path.cwd()}", file=sys.stderr)
        return 1
    try:
        new_version = bump_patch(cargo_toml)
    except (ValueError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    print(new_version)
    return 0


if __name__ == "__main__":
    sys.exit(main())
