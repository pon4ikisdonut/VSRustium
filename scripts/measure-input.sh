#!/usr/bin/env bash
# Measure a real editor on a private X server. Never type into a desktop session.
# bash scripts/measure-input.sh target/release/vsr-app --runs 3 --pairs 20
set -euo pipefail
binary=$(realpath -- "$1")
[[ -f "$binary" && -x "$binary" ]]
shift
xvfb-run -a -s '-screen 0 1600x1000x24 -nolisten tcp' \
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET LIBGL_ALWAYS_SOFTWARE=1 \
    python3 -I -B - "$binary" "$@" <<'PY'
"""Observe the first text frame and key-to-pixel delay under Xvfb.

Poll a fixed part of the first line away from the caret, gutter and minimap.
The two expected images come from an actual insertion and deletion in this
process. Match every pixel. Verify the final edit independently on disk.
"""
import argparse
import ctypes as c
import hashlib
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def xdo(*args, check=True):
    reply = subprocess.run(
        ["xdotool", *map(str, args)], capture_output=True, timeout=8, check=check, text=True
    )
    return reply.stdout.strip()


class Image(c.Structure):
    # Public prefix of XImage in Xlib.h. Use ZPixmap on 24-bit Xvfb only.
    _fields_ = [
        ("width", c.c_int), ("height", c.c_int), ("xoffset", c.c_int),
        ("format", c.c_int), ("data", c.c_void_p), ("byte_order", c.c_int),
        ("bitmap_unit", c.c_int), ("bitmap_bit_order", c.c_int), ("bitmap_pad", c.c_int),
        ("depth", c.c_int), ("stride", c.c_int), ("bpp", c.c_int),
    ]


def bind(lib, name, result, *args):
    func = getattr(lib, name)
    func.argtypes, func.restype = args, result
    return func


x11 = c.CDLL("libX11.so.6")
xtst = c.CDLL("libXtst.so.6")
display = bind(x11, "XOpenDisplay", c.c_void_p, c.c_char_p)(None)
if not display:
    raise RuntimeError("Cannot open the private Xvfb display")
capture = bind(x11, "XGetImage", c.POINTER(Image), c.c_void_p, c.c_ulong, c.c_int, c.c_int,
               c.c_uint, c.c_uint, c.c_ulong, c.c_int)
dispose = bind(x11, "XDestroyImage", c.c_int, c.POINTER(Image))
code = bind(x11, "XKeysymToKeycode", c.c_ubyte, c.c_void_p, c.c_ulong)
fake = bind(xtst, "XTestFakeKeyEvent", c.c_int, c.c_void_p, c.c_uint, c.c_int, c.c_ulong)
flush = bind(x11, "XFlush", c.c_int, c.c_void_p)
focus = bind(x11, "XSetInputFocus", c.c_int, c.c_void_p, c.c_ulong, c.c_int, c.c_ulong)
insert, erase = code(display, ord("m")), code(display, 0xFF08)
if not insert or not erase:
    raise RuntimeError("Expected m and BackSpace on the X11 keyboard")


def pixels(window):
    image = capture(display, window, 423, 92, 240, 24, -1, 2)
    if not image:
        raise RuntimeError("Text rectangle unavailable")
    try:
        tile = image.contents
        if (tile.width, tile.height, tile.depth, tile.bpp, tile.stride) != (240, 24, 24, 32, 960):
            raise RuntimeError("Unexpected X11 pixel layout")
        return c.string_at(tile.data, tile.stride * tile.height)
    finally:
        dispose(image)


def keypress(key):
    start = time.perf_counter()
    if not fake(display, key, 1, 0) or not fake(display, key, 0, 0):
        raise RuntimeError("XTest event failed")
    flush(display)
    return start


def latency(window, key, expected):
    start = keypress(key)
    while True:
        observed = pixels(window)
        elapsed = time.perf_counter() - start
        if observed == expected:
            return round(elapsed * 1000, 3)
        if elapsed > 5:
            raise TimeoutError("Expected text frame was never painted")
        time.sleep(0.001)


def fixture(size):
    line = b"VSRustium quick brown fox 0123456789 / input delay " * 2
    return (line.ljust(127) + b"\n") * (size // 128)


def measure(root, size):
    path = root / "typing.txt"
    source = fixture(size)
    path.write_bytes(source)
    prefs = root / "profile" / "config" / "User"
    prefs.mkdir(parents=True)
    settings = {"files.autoSave": "off", "update.mode": "none"}
    if args.no_recovery:
        settings["files.hotExit"] = "off"
    (prefs / "settings.json").write_text(json.dumps(settings), encoding="utf-8")
    env = dict(os.environ, VSRUSTIUM_USER_DATA_DIR=str(root / "profile"),
               GIT_CEILING_DIRECTORIES=str(root))
    for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
        env.pop(name, None)
    start = time.perf_counter()
    proc = subprocess.Popen(
        [args.binary, path], cwd=root, env=env,
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
    )
    try:
        while True:
            visible = xdo("search", "--onlyvisible", "--pid", proc.pid, check=False).splitlines()
            if visible:
                window = int(visible[0])
                break
            if proc.poll() is not None or time.perf_counter() - start > 30:
                raise TimeoutError("No editor window")
            time.sleep(0.004)
        mapped = time.perf_counter()
        focus(display, window, 2, 0)  # RevertToParent, CurrentTime
        # Record the first observation of every distinct frame until stable.
        first_seen = {}
        while time.perf_counter() - mapped < 1.5:
            tile = pixels(window)
            first_seen.setdefault(tile, time.perf_counter())
            if len(first_seen) > 256:
                raise RuntimeError("Unstable reference region")
            time.sleep(0.002)
        idle = pixels(window)
        if idle not in first_seen:
            raise RuntimeError("No stable text area after launch")
        first_frame = first_seen[idle]
        xdo("mousemove", "--window", window, 515, 107, "click", "1")
        xdo("key", "--clearmodifiers", "ctrl+Home")
        time.sleep(0.20)
        before = pixels(window)
        keypress(insert)
        time.sleep(0.35)
        after = pixels(window)
        changed = sum(a != b for a, b in zip(before, after))
        if changed < 256 or idle != before:
            raise RuntimeError(f"Verify the first-line capture area ({changed} changed bytes)")
        latency(window, erase, before)
        if xdo("getwindowfocus") != str(window):
            raise RuntimeError("The editor lost keyboard focus")
        results = {"insert_ms": [], "backspace_ms": []}
        for _ in range(args.pairs):
            time.sleep(0.050)
            results["insert_ms"].append(latency(window, insert, after))
            time.sleep(0.050)
            results["backspace_ms"].append(latency(window, erase, before))
        latency(window, insert, after)
        xdo("key", "--clearmodifiers", "ctrl+s")
        expected = b"m" + source
        deadline = time.perf_counter() + 10
        while not path.exists() or path.stat().st_size != len(expected):
            if proc.poll() is not None or time.perf_counter() > deadline:
                raise RuntimeError("The editor did not save the final edit")
            time.sleep(0.05)
        if path.read_bytes() != expected:
            raise RuntimeError("Editor output differs from the injected input")
        xdo("key", "--clearmodifiers", "ctrl+q", check=False)
        if proc.wait(timeout=10) != 0:
            raise RuntimeError("The editor did not exit cleanly")
        return {
            "window_ms": round((mapped - start) * 1000, 3),
            "text_ms": round((first_frame - start) * 1000, 3),
            "changed_bytes": changed, **results,
        }
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


parser = argparse.ArgumentParser()
parser.add_argument("binary", type=Path)
parser.add_argument("--runs", type=int, default=3)
parser.add_argument("--pairs", type=int, default=20)
parser.add_argument("--no-recovery", action="store_true",
                    help="Disable Hot Exit in this disposable profile for comparison")
args = parser.parse_args()
if not 1 <= args.runs <= 30 or not 1 <= args.pairs <= 200:
    parser.error("Use 1–30 runs and 1–200 pairs per run")
report = {"sha256": hashlib.sha256(args.binary.read_bytes()).hexdigest(),
          "recovery": not args.no_recovery,
          "runs": args.runs, "pairs": args.pairs, "scenarios": {}}
for size in (4096, 8 * 1024 * 1024):
    samples = []
    for _ in range(args.runs):
        with tempfile.TemporaryDirectory(prefix="vsr-input-") as temp:
            samples.append(measure(Path(temp), size))
    summary = {}
    for field in ("window_ms", "text_ms", "insert_ms", "backspace_ms"):
        values = [v for row in samples for v in (row[field] if isinstance(row[field], list)
                                                 else [row[field]])]
        summary[field] = {"median": round(statistics.median(values), 3), "max": max(values)}
        if len(values) >= 20:
            summary[field]["p95"] = sorted(values)[math.ceil(len(values) * .95) - 1]
    report["scenarios"][str(size)] = {"samples": samples, "summary": summary}
print(json.dumps(report, indent=2))
PY
