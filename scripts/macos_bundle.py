"""Static checks for the two thin .app archives from package-macos.sh.

No extraction, execution or trust decisions. Run codesign on macOS separately.
"""

import plistlib
import stat
import struct
from xml.parsers.expat import ExpatError
import zipfile

from release import ROOT

CONTENTS = "VSRustium.app/Contents/"
EXECUTABLE = CONTENTS + "MacOS/vsr-app"
PLIST = CONTENTS + "Info.plist"
SIGNATURE = CONTENTS + "_CodeSignature/CodeResources"
DIRECTORIES = {"VSRustium.app/", CONTENTS, CONTENTS + "_CodeSignature/",
               CONTENTS + "MacOS/", CONTENTS + "Resources/"}
RESOURCES = {"LICENSE": ROOT / "LICENSE"}
for name in ("NOTICE.md", "LICENSE-codicons", "LICENSE-seti", "LICENSE-vscode"):
    RESOURCES[name] = ROOT / "crates/vsr-app/assets" / name

# Thin 64-bit Mach-O CPU type and conservative maximum deployment target.
# The editor does not infer a supported OS or authorize installation from this.
TARGETS = {"arm64": 0x0100000C, "x86_64": 0x01000007}
RUNTIME = "macos-11.0"
HEADER_LIMIT = 1024 * 1024


def require(condition, message):
    if not condition:
        raise ValueError(f"macOS bundle: {message}")


def check_header(header, length, arch):
    require(len(header) >= 32, "truncated Mach-O header")
    magic, cpu, _, kind, count, size, _, _ = struct.unpack_from("<8I", header)
    require(magic == 0xFEEDFACF and cpu == TARGETS[arch] and kind == 2,
            f"expected a thin {arch} Mach-O executable")
    end = 32 + size
    require(end <= len(header) and count <= size // 8, "invalid load command table")
    minimum = signature = None
    pos = 32
    for _ in range(count):
        require(pos + 8 <= end, "truncated load command")
        command, width = struct.unpack_from("<2I", header, pos)
        require(width >= 8 and width % 8 == 0 and pos + width <= end, "invalid load command")
        if command in (0x24, 0x32):  # LC_VERSION_MIN_MACOSX or LC_BUILD_VERSION
            require(minimum is None and width >= 16, "ambiguous deployment target")
            if command == 0x32:
                require(width >= 24 and struct.unpack_from("<I", header, pos + 8)[0] == 1,
                        "expected macOS platform")
            minimum = struct.unpack_from("<I", header, pos + (8 if command == 0x24 else 12))[0]
        if command == 0x1D:  # LC_CODE_SIGNATURE, not a check of the Apple signature
            require(signature is None and width == 16, "invalid signature command")
            signature, length_in_file = struct.unpack_from("<2I", header, pos + 8)
            require(signature >= end and length_in_file > 0 and signature + length_in_file == length,
                    "invalid embedded signature bounds")
        pos += width
    require(pos == end and signature is not None, "missing signature or inconsistent commands")
    require(minimum is not None and 0 < minimum <= 0x0B0000, "unexpected deployment target")


def check_info(data, version):
    require(len(data) <= 65536 and b"<!" not in data, "unexpected Info.plist")
    try:
        info = plistlib.loads(data, fmt=plistlib.FMT_XML)
    except (ValueError, ExpatError, plistlib.InvalidFileException, TypeError, IndexError) as exc:
        raise ValueError("macOS bundle: invalid Info.plist") from exc
    expected = {
        "CFBundleName": "VSRustium",
        "CFBundleIdentifier": "io.github.pon4ikisdonut.vsrustium",
        "CFBundleExecutable": "vsr-app",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "NSHighResolutionCapable": True,
    }
    require(info == expected and info["NSHighResolutionCapable"] is True
            and data.count(b"<key>") == len(expected), "unexpected Info.plist metadata")


def check(path, version, arch, maximum):
    resources = {CONTENTS + "Resources/" + n: p for n, p in RESOURCES.items()}
    expected = DIRECTORIES | set(resources) | {EXECUTABLE, PLIST, SIGNATURE}
    with zipfile.ZipFile(path) as archive:
        entries = archive.infolist()
        require(len(entries) == len(expected) and set(archive.namelist()) == expected,
                "unexpected ZIP members")
        require(sum(entry.file_size for entry in entries) <= maximum, "oversized ZIP")
        for entry in entries:
            name, mode = entry.filename, entry.external_attr >> 16
            require(entry.orig_filename == name and not entry.flag_bits & 1
                    and entry.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED),
                    "invalid ZIP entry")
            if name in DIRECTORIES:
                require(stat.S_ISDIR(mode) and not entry.file_size and mode & 0o500 == 0o500
                        and not mode & 0o7022, "invalid directory")
                archive.read(entry)
                continue
            executable = name == EXECUTABLE
            require(stat.S_ISREG(mode) and entry.file_size and not mode & 0o7022
                    and mode & stat.S_IRUSR and (mode & stat.S_IXUSR if executable
                                                else not mode & 0o111), "unexpected file type or mode")
            if name == EXECUTABLE:
                with archive.open(entry) as stream:
                    block = stream.read(HEADER_LIMIT)
                    check_header(block, entry.file_size, arch)
                    banner = f"VSRustium {version}\n".encode()
                    found = False
                    tail = b""
                    while block:
                        found |= banner in tail + block
                        tail = block[-len(banner):]
                        block = stream.read(HEADER_LIMIT)
                    require(found, "missing version banner")
                continue
            require(entry.file_size <= HEADER_LIMIT, "oversized metadata")
            data = archive.read(entry)
            if name == PLIST:
                check_info(data, version)
            elif name in resources:
                require(data == resources[name].read_bytes().replace(b"\r\n", b"\n"),
                        f"unexpected resource {name}")
            # CodeResources is covered by the ZIP digest. Only codesign on
            # the Mac runner can verify it against the extracted bundle.
