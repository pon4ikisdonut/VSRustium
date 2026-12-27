#!/usr/bin/env python3
"""Package a local vsr-app build using Python 3.11+, GNU binutils, tar and gzip."""

import os
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from shutil import copyfile

ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
ASSETS = ROOT / "packaging/linux"
ARCHITECTURES = {
    "Advanced Micro Devices X86-64": "amd64",
    "AArch64": "arm64",
}


def runtime_requirements(binary):
    elf = subprocess.check_output(
        ["readelf", "-h", "-d", "-V", binary], text=True, env=dict(os.environ, LC_ALL="C")
    )
    machine = re.search(r"Machine:\s*(.+)", elf).group(1)
    if machine not in ARCHITECTURES or "little endian" not in elf or "ELF64" not in elf:
        raise SystemExit(f"Unsupported ELF architecture: {machine}")

    # Include libm and the loader when computing the minimum glibc version.
    versions = re.findall(r"Name: GLIBC_([0-9.]+)", elf)
    if not versions:
        raise SystemExit("Expected a dynamically linked glibc build")
    glibc = max(versions, key=lambda version: tuple(map(int, version.split("."))))
    depends = [f"libc6 (>= {glibc})"]
    for library in re.findall(r"\(NEEDED\).*?\[(.+?)\]", elf):
        if library == "libgcc_s.so.1":
            depends.append("libgcc-s1")
        elif library not in {"libc.so.6", "libm.so.6", "libdl.so.2", "libpthread.so.0",
                             "librt.so.1", "ld-linux-x86-64.so.2", "ld-linux-aarch64.so.1"}:
            raise SystemExit(f"Unmapped shared library: {library}")

    # winit and glutin load the display and graphics libraries at runtime.
    depends.extend([
        "libegl1", "libgl1", "libx11-6", "libx11-xcb1", "libxcb1", "libxcursor1",
        "libxi6", "libxrandr2", "libxrender1", "libxkbcommon0", "libxkbcommon-x11-0",
        "libwayland-client0", "libwayland-cursor0", "libwayland-egl1",
    ])
    return ARCHITECTURES[machine], ", ".join(depends)


def archive(directory):
    # Normalize timestamps, ownership, permissions and ordering for identical inputs.
    subprocess.run([
        "tar", "--sort=name", "--format=gnu", "--mtime=@0", "--owner=0", "--group=0",
        "--numeric-owner", "--mode=u+rwX,go+rX,go-w", "-cf", f"{directory}.tar",
        "-C", directory, ".",
    ], check=True)
    subprocess.run(["gzip", "-n", f"{directory}.tar"], check=True)


def package(binary):
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
    version = workspace["version"]
    arch, depends = runtime_requirements(binary)
    if subprocess.check_output([binary, "--version"], text=True).strip() != f"VSRustium {version}":
        raise SystemExit(f"Binary version differs from workspace {version}. Rebuild vsr-app.")

    output = TARGET / "deb" / f"vsrustium_{version}_{arch}.deb"
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        build = Path(temp)
        data = build / "data"
        files = {
            "usr/bin/vsr-app": binary,
            "usr/share/applications/vsrustium.desktop": ASSETS / "vsrustium.desktop",
            "usr/share/icons/hicolor/scalable/apps/vsrustium.svg": ASSETS / "vsrustium.svg",
            "usr/share/doc/vsrustium/copyright": ROOT / "LICENSE",
        }
        for asset in (ROOT / "crates/vsr-app/assets").iterdir():
            if asset.name.startswith("LICENSE-") or asset.name == "NOTICE.md":
                files[f"usr/share/doc/vsrustium/{asset.name}"] = asset
        size = 0
        for path, source in files.items():
            destination = data / path
            destination.parent.mkdir(parents=True, exist_ok=True)
            copyfile(source, destination)
            destination.chmod(0o755 if source == binary else 0o644)
            size += (destination.stat().st_size + 1023) // 1024

        control = build / "control"
        control.mkdir()
        (control / "control").write_text(f"""Package: vsrustium
Version: {version}
Architecture: {arch}
Maintainer: {workspace["authors"][0]} <{workspace["authors"][0]}@users.noreply.github.com>
Section: editors
Priority: optional
Installed-Size: {size}
Depends: {depends}
Recommends: git, xdg-desktop-portal
Homepage: {workspace["repository"]}
Description: Native Rust code editor and development environment
 VSRustium includes a project explorer, integrated terminal, Git integration,
 syntax highlighting and support for language servers and debug adapters.
""")
        (build / "debian-binary").write_text("2.0\n")
        archive(control)
        archive(data)
        subprocess.run([
            "ar", "rcD", output.name, "debian-binary", "control.tar.gz", "data.tar.gz",
        ], cwd=build, check=True)
        (build / output.name).replace(output)
    print(output)


if __name__ == "__main__":
    if len(sys.argv) > 2:
        raise SystemExit(f"Usage: {sys.argv[0]} [path/to/vsr-app]")
    package(Path(sys.argv[1]).resolve() if len(sys.argv) == 2 else TARGET / "release/vsr-app")
