#!/usr/bin/env python3
"""Offline tests with inert package fixtures and temporary Ed25519 keys only."""

import argparse
import gzip
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import plistlib
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from release import arch_recipe

spec = importlib.util.spec_from_file_location("manifest", Path(__file__).with_name("update-manifest.py"))
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
VERSION = "0.2.0"
PREVIOUS = "0.1.6"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
FAKE_RUNTIME = b"Inert AppImage test header".ljust(m.appimage.RUNTIME_SIZE, b"\0")


def ephemeral_key(directory):
    key = directory / "fixture.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", key], check=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    if not public.startswith(m.ED25519_SPKI) or len(public) != len(m.ED25519_SPKI) + 32:
        raise ValueError("Unexpected test public key")
    return key, public[len(m.ED25519_SPKI):].hex().encode()


def tar(files):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as archive:
        for name, payload in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(payload)
            info.mode = 0o755 if name.endswith("/vsr-app") else 0o644
            archive.addfile(info, io.BytesIO(payload))
    return data.getvalue()


def ar(name, data):
    header = f"{name + '/':16s}{0:<12}{0:<6}{0:<6}{100644:<8}{len(data):<10}\x60\n"
    return header.encode() + data + b"\n" * (len(data) % 2)


def compress(data):
    if sys.version_info >= (3, 14):
        from compression import zstd
        return zstd.compress(data)
    return subprocess.check_output(["zstd", "-qc"], input=data)


def payload(elf, section):
    items = {"usr/bin/vsr-app": elf, "usr/share/applications/vsrustium.desktop": b"example",
             "usr/share/icons/hicolor/scalable/apps/vsrustium.svg": b"example"}
    for name in sorted(m.LICENSES | {"copyright"}):
        items[f"usr/share/{section}/vsrustium/{name}"] = b"fixture"
    return items


def mac_archive(path, version, arch, *, wrong_cpu=False, extra=False, symlink=False,
                wrong_version=False, target=0x0B0000, wrong_banner=False, invalid_size=False,
                mode=0o755):
    mac = m.macos_bundle
    info = {
        "CFBundleName": "VSRustium",
        "CFBundleIdentifier": "io.github.pon4ikisdonut.vsrustium",
        "CFBundleExecutable": "vsr-app",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": "0.1.0" if wrong_version else version,
        "NSHighResolutionCapable": True,
    }
    plist = plistlib.dumps(info).split(b"\n", 2)[2]  # Match our generated plist without a DTD.
    commands = (struct.pack("<6I", 0x32, 24, 1, target, 0, 0) if arch == "arm64"
                else struct.pack("<4I", 0x24, 16, target, 0))
    marker = b"no banner" if wrong_banner else f"VSRustium {version}\n".encode()
    offset = 32 + len(commands) + 16 + len(marker)
    commands += struct.pack("<4I", 0x1D, 16, offset, 99 if invalid_size else 1)
    header = struct.pack("<8I", 0xFEEDFACF, 0 if wrong_cpu else mac.TARGETS[arch],
                         0, 2, 2, len(commands), 0, 0)
    with zipfile.ZipFile(path, "w") as archive:
        def put(name, data, mode=stat.S_IFREG | 0o644):
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = mode << 16
            archive.writestr(entry, data)
        for directory in sorted(mac.DIRECTORIES):
            put(directory, b"", stat.S_IFDIR | 0o755)
        for name, source in mac.RESOURCES.items():
            put(mac.CONTENTS + "Resources/" + name, source.read_bytes().replace(b"\r\n", b"\n"))
        put(mac.SIGNATURE, b"inert")
        put(mac.PLIST, plist)
        put(mac.EXECUTABLE, header + commands + marker + b"\0",
            (stat.S_IFLNK if symlink else stat.S_IFREG) | mode)
        if extra:
            put("../out", b"unexpected")
    line = f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
    (path.parent / (path.name + ".sha256")).write_bytes(line.encode())


def stage_files(stage, version, *, machine=b"\x64\x86", elf_arch=b"\x3e\0", glibc="2.36",
                arch="x86_64", deb_version=None, banner=None, mixed_binary=False, extra=False,
                corrupt_image=None):
    """Inert synthetic headers deliberately contain no program code."""
    win, linux, deb, pkg, image = [stage / entry[2] for entry in m.targets(version)]
    marker = f"VSRustium {banner or version}\n".encode()
    pe = b"MZ".ljust(60, b"\0") + b"\x40\0\0\0" + b"PE\0\0" + machine + bytes(18)
    with zipfile.ZipFile(win, "w") as archive:
        archive.writestr("vsr-app.exe", pe + b"\x0b\x02" + marker)
        for name in sorted(m.LICENSES | {"README.md", "CHANGELOG.md", "LICENSE"}):
            archive.writestr(name, "fixture")
        if extra:
            archive.writestr("../unknown", b"extra")
    elf = b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + b"\x03\0" + elf_arch + marker
    linux.write_bytes(elf)
    info = (f"Package: vsrustium\nVersion: {deb_version or version}\nArchitecture: amd64\n"
            f"Depends: libc6 (>= {glibc}), libegl1\n")
    deb.write_bytes(b"!<arch>\n" + ar("debian-binary", b"2.0\n")
                    + ar("control.tar.gz", gzip.compress(tar({"./control": info.encode()})))
                    + ar("data.tar.gz", gzip.compress(tar(payload(elf, "doc")))))
    arch_files = payload(elf + (b"different" if mixed_binary else b""), "licenses")
    arch_files[".BUILDINFO"] = arch_files[".MTREE"] = b"example"
    arch_files[".PKGINFO"] = (f"pkgname = vsrustium\npkgver = {version}-1\narch = {arch}\n").encode()
    pkg.write_bytes(compress(tar(arch_files)))
    arch_recipe(m.ROOT, stage, version)
    image.unlink(missing_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        runtime = Path(tmp) / "runtime"
        runtime.write_bytes(FAKE_RUNTIME)
        m.appimage.build(image, linux, runtime)
    if corrupt_image:
        data = bytearray(image.read_bytes())
        if corrupt_image == "extra":
            data.extend(b"trailing data")
        else:
            data[0 if corrupt_image == "runtime" else -1] ^= 1
        image.write_bytes(data)

    def line(path):
        return f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n".encode()
    (stage / (win.name + ".sha256")).write_bytes(line(win))
    for name, cpu in m.mac_targets(version).items():
        mac_archive(stage / name, version, cpu)
    (stage / "SHA256SUMS").write_bytes(b"".join(map(line, (linux, deb, pkg, image, stage / "PKGBUILD"))))


@patch.object(m.appimage, "RUNTIME_SHA256", hashlib.sha256(FAKE_RUNTIME).hexdigest())
def signed_fixture(folder, version, previous, commit):
    # The only export is a disposable public pin next to inert signed test data.
    folder.mkdir()
    stage = folder / "stage"
    stage.mkdir()
    stage_files(stage, version)
    with tempfile.TemporaryDirectory() as temporary:
        key, pin = ephemeral_key(Path(temporary))
        m.sign(stage, version, commit, previous, pin, key)
    m.verify(stage, version, commit, previous, pin)
    (folder / "release-key.hex").write_bytes(pin + b"\n")


class ManifestTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.enterClassContext(patch.object(m.appimage, "RUNTIME_SHA256", hashlib.sha256(FAKE_RUNTIME).hexdigest()))
        work = tempfile.TemporaryDirectory()
        cls.addClassCleanup(work.cleanup)
        cls.key, cls.pin = ephemeral_key(Path(work.name))

    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="vsr test ")
        self.addCleanup(folder.cleanup)
        self.stage = Path(folder.name)
        self.args = (self.stage, VERSION, COMMIT, PREVIOUS)
        stage_files(self.stage, VERSION)

    def test_reproducible_bytes_and_exclusive_output(self):
        first = m.audit(*self.args)
        self.assertEqual(first, m.audit(*self.args))
        self.assertEqual(len(json.loads(first)["assets"]), 5)
        m.sign(*self.args, self.pin, self.key)
        m.verify(*self.args, self.pin)
        self.assertEqual((self.stage / m.MANIFEST).read_bytes(), first)
        self.assertEqual((self.stage / m.SIGNATURE).stat().st_size, 64)
        with self.assertRaisesRegex(ValueError, "Unexpected or missing"):
            m.sign(*self.args, self.pin, self.key)

    def test_macos_release_requires_both_bundles_and_their_checksums(self):
        stage = self.stage / "current"
        stage.mkdir()
        version = "0.2.3"
        args = stage, version, COMMIT, "0.2.2"
        stage_files(stage, version)
        manifest = json.loads(m.audit(*args))
        self.assertEqual(manifest["schema"], 2)
        self.assertEqual([a["arch"] for a in manifest["assets"][5:]], ["arm64", "x86_64"])
        for path in stage.glob("*-macos-*.zip*"):
            original = path.read_bytes()
            path.unlink()
            with self.assertRaisesRegex(ValueError, "missing release"):
                m.audit(*args)
            path.write_bytes(b"bad")
            with self.assertRaisesRegex(ValueError, "macOS checksum"):
                m.audit(*args)
            path.write_bytes(original)
        m.sign(*args, self.pin, self.key)
        self.assertEqual(len(list(stage.iterdir())), 14)
        m.verify(*args, self.pin)

    def test_macos_rejects_mislabeled_or_unsafe_contents_after_rehash(self):
        stage = self.stage / "newer"
        stage.mkdir()
        version = "0.2.4"
        stage_files(stage, version)
        name, arch = next(iter(m.mac_targets(version).items()))
        for options, message in [
            ({"wrong_cpu": True}, "Mach-O"),
            ({"extra": True}, "ZIP members"),
            ({"symlink": True}, "file type"),
            ({"mode": 0o645}, "file type"),
            ({"mode": 0o177}, "file type"),
            ({"mode": 0o777}, "file type"),
            ({"wrong_version": True}, "Info.plist metadata"),
            ({"wrong_banner": True}, "version banner"),
            ({"target": 0x0C0000}, "deployment target"),
            ({"invalid_size": True}, "signature bounds"),
        ]:
            with self.subTest(options=options):
                mac_archive(stage / name, version, arch, **options)
                with self.assertRaisesRegex(ValueError, message):
                    m.audit(stage, version, COMMIT, "0.2.3")

    def test_incomplete_extra_linked_and_duplicate_entries(self):
        path = self.stage / "vsr-app"
        old = path.rename(self.stage / "wrong")
        with self.assertRaisesRegex(ValueError, "Unexpected or missing"):
            m.audit(*self.args)
        old.rename(path)
        extra = self.stage / "surprise"
        extra.write_bytes(b"unknown")
        with self.assertRaisesRegex(ValueError, "Unexpected or missing"):
            m.audit(*self.args)
        extra.unlink()
        sums = self.stage / "SHA256SUMS"
        original = sums.read_bytes()
        sums.write_bytes(original + original)
        with self.assertRaisesRegex(ValueError, "Linux checksum"):
            m.audit(*self.args)
        sums.write_bytes(original)
        with tempfile.TemporaryDirectory() as folder:
            linked = Path(folder) / "copy"
            linked.hardlink_to(path)
            with self.assertRaisesRegex(ValueError, "ordinary file"):
                m.audit(*self.args)
        next(self.stage.glob("*.zip.sha256")).write_bytes(b"fake")
        with self.assertRaisesRegex(ValueError, "Windows checksum"):
            m.audit(*self.args)

    def test_debian_glibc_accepts_an_optional_patch_component(self):
        for version in ("2.2.5", "2.36", "2.36.0"):
            with self.subTest(version=version):
                stage_files(self.stage, VERSION, glibc=version)
                self.assertTrue(m.audit(*self.args))

    def test_payload_mismatch_even_with_recomputed_checksums(self):
        for kwargs, error in [
            ({"machine": b"\x4c\x01"}, "PE32"),
            ({"elf_arch": b"\xb7\0"}, "ELF64"),
            ({"glibc": "2.43"}, "glibc"),
            ({"glibc": "2.36.1"}, "glibc"),
            ({"glibc": "2.36.0.0"}, "glibc"),
            ({"arch": "aarch64"}, "Arch package"),
            ({"deb_version": "0.2.1"}, "Debian package"),
            ({"banner": "0.1.9"}, "version banner"),
            ({"mixed_binary": True}, "differs from standalone"),
            ({"corrupt_image": "runtime"}, "AppImage runtime"),
            ({"corrupt_image": "payload"}, "AppImage payload"),
            ({"corrupt_image": "extra"}, "AppImage contains trailing data"),
            ({"extra": True}, "ZIP members"),
        ]:
            with self.subTest(kwargs=kwargs):
                stage_files(self.stage, VERSION, **kwargs)
                with self.assertRaisesRegex(ValueError, error):
                    m.audit(*self.args)

    def test_wrong_pin_missing_pin_and_tamper(self):
        with self.assertRaisesRegex(ValueError, "release key pin"):
            m.sign(*self.args, b"", self.key)
        with self.assertRaisesRegex(ValueError, "signature verification failed"):
            m.sign(*self.args, b"42" * 32, self.key)
        self.assertFalse((self.stage / m.SIGNATURE).exists())
        m.sign(*self.args, self.pin, self.key)
        for name in (m.MANIFEST, m.SIGNATURE, "vsr-app", "PKGBUILD"):
            with self.subTest(name=name):
                path = self.stage / name
                original = path.read_bytes()
                path.write_bytes(bytes([original[0] ^ 1]) + original[1:])
                with self.assertRaises(ValueError):
                    m.verify(*self.args, self.pin)
                path.write_bytes(original)

    def test_authenticated_but_wrong_metadata_and_commit(self):
        m.sign(*self.args, self.pin, self.key)
        with self.assertRaisesRegex(ValueError, "Manifest does not match"):
            m.verify(self.stage, VERSION, "f" * 40, PREVIOUS, self.pin)
        message = (self.stage / m.MANIFEST).read_bytes()
        for altered in (message.replace(b'"schema":1', b'"schema":1,"schema":1'),
                        message.replace(b"windows-10", b"windows-11"),
                        message.replace(b"x86_64", b"aarch64")):
            (self.stage / m.MANIFEST).write_bytes(altered)
            (self.stage / m.SIGNATURE).write_bytes(m.signature(altered, self.pin, key=self.key))
            with self.assertRaisesRegex(ValueError, "Manifest does not match"):
                m.verify(*self.args, self.pin)

    def test_replay_and_version_boundary(self):
        for previous in (VERSION, "0.2.1", "0.1.09", "v0.1.9", "0.1.9-rc.1"):
            with self.subTest(previous=previous), self.assertRaises(ValueError):
                m.audit(self.stage, VERSION, COMMIT, previous)
        self.assertGreater(m.version_tuple("0.1.10"), m.version_tuple("0.1.9"))
        with self.assertRaises(ValueError):
            m.audit(self.stage, VERSION, "0" * 40, PREVIOUS)


if __name__ == "__main__":
    if "--fixture" in sys.argv:
        parser = argparse.ArgumentParser(description="Export inert test packages to a new directory")
        parser.add_argument("--fixture", type=Path, required=True)
        parser.add_argument("--version", default=VERSION)
        parser.add_argument("--previous-version", default=PREVIOUS)
        parser.add_argument("--commit", default=COMMIT)
        args = parser.parse_args()
        m.version_tuple(args.version)
        signed_fixture(args.fixture, args.version, args.previous_version, args.commit)
    else:
        unittest.main()
