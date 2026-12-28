#!/usr/bin/env python3
"""Measure an isolated Linux X11 launch with verified cold/warm executable pages.

    xvfb-run -a env LIBGL_ALWAYS_SOFTWARE=1 python3 scripts/measure-linux.py \
        target/release/vsr-app --runs 3 --settle 5 --sample 8

Only evict a private copy of the executable. System libraries, fonts, project
files and underlying device caches may stay warm throughout. A mapped window
does not guarantee the first frame has been painted. Requires xdotool and a
local, executable, file-backed temporary directory (set TMPDIR if needed).
"""

import argparse
import ctypes
import hashlib
import json
import mmap
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import time


def project(path):
    """Same 4 MiB data set as measure-windows.ps1."""
    for i in range(1024):
        folder = path / f"src_{i // 16:02d}"
        folder.mkdir(parents=True, exist_ok=True)
        body = f"source {i}\r\n"
        if i % 8 == 0:
            body += "Ж🌍e\u0301 vsrustium_search_token vsrustium_search_token\r\n"
        body += "const value = '雪';\r\n" * 160
        data = body.encode().ljust(4096)
        if len(data) != 4096:
            raise ValueError("Unexpected fixture size")
        (folder / f"file_{i:04d}.txt").write_bytes(data)


def residency(fd, length):
    """mincore on a private mapping observes residency without reading pages."""
    count = (length + mmap.PAGESIZE - 1) // mmap.PAGESIZE
    vector = (ctypes.c_ubyte * count)()
    libc = ctypes.CDLL(None, use_errno=True)
    with mmap.mmap(fd, length, access=mmap.ACCESS_COPY) as mapping:
        address = ctypes.addressof(ctypes.c_char.from_buffer(mapping))
        if libc.mincore(ctypes.c_void_p(address), ctypes.c_size_t(length), vector):
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error))
    return sum(v & 1 for v in vector), count


def prepare(binary, mode):
    with binary.open("rb") as stream:
        fd = stream.fileno()
        length = os.fstat(fd).st_size
        os.fsync(fd)
        until = time.monotonic() + 2
        while True:
            if mode == "cold":
                os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
            else:
                stream.seek(0)
                while stream.read(1024 * 1024):
                    pass
            pages, total = residency(fd, length)
            if pages == (0 if mode == "cold" else total):
                return pages, total
            if time.monotonic() >= until:
                raise RuntimeError(
                    f"Cannot establish {mode} executable cache ({pages}/{total} resident). "
                    "Use a local filesystem such as ext4 for TMPDIR."
                )
            time.sleep(0.05)


def window(process, env):
    if process.poll() is not None:
        raise RuntimeError(f"Editor exited with status {process.returncode}")
    probe = subprocess.run(
        ["xdotool", "search", "--onlyvisible", "--pid", str(process.pid)],
        env=env, capture_output=True, timeout=3, check=False,
    )
    if probe.returncode not in (0, 1) or probe.stderr:
        raise RuntimeError(f"Cannot query X11 windows: {probe.stderr.decode(errors='replace')}")
    return bool(probe.stdout.strip())


def measure(root, binary, run, scenario, mode, args):
    profile = root / f"{run}-{scenario}-{mode}"
    user = profile / "config/User"
    user.mkdir(parents=True)
    (user / "settings.json").write_text('{"update.mode":"none","files.hotExit":"off"}')
    env = dict(os.environ, VSRUSTIUM_USER_DATA_DIR=str(profile), GIT_CEILING_DIRECTORIES=str(root))
    for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"):
        env.pop(key, None)
    cmd = [binary, "--new-window"]
    if scenario == "project":
        cmd.append(root / "workspace")
    pages, total = prepare(binary, mode)
    start = time.monotonic()
    with subprocess.Popen(cmd, env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL) as proc:
        try:
            while not window(proc, env):
                if time.monotonic() - start > 30:
                    raise TimeoutError("No visible X11 editor window within 30 seconds")
                time.sleep(0.010)
            mapped_ms = round((time.monotonic() - start) * 1000, 2)
            time.sleep(args.settle)
            pid = Path(f"/proc/{proc.pid}")

            def cpu_time():
                # Fields 14 and 15 follow the process name in parentheses.
                fields = (pid / "stat").read_text().rsplit(")", 1)[1].split()
                return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")

            start = time.monotonic()
            initial = cpu_time()
            rss = []
            for _ in range(args.sample):
                time.sleep(1)
                if not window(proc, env):
                    raise RuntimeError("Window disappeared during sampling")
                status = (pid / "status").read_text().splitlines()
                rss.append(next(int(s.split()[1]) * 1024 for s in status if s.startswith("VmRSS:")))
            cpu = cpu_time() - initial
            elapsed = time.monotonic() - start
            return dict(
                run=run, scenario=scenario, executable_cache=mode,
                resident_pages_before_launch=pages, executable_pages=total,
                window_detected_ms=mapped_ms, idle_sample_seconds=round(elapsed, 3),
                mean_rss_bytes=round(sum(rss) / len(rss)), cpu_seconds=round(cpu, 3),
                cpu_percent_one_core=round(cpu * 100 / elapsed, 3),
            )
        finally:
            # Only this invocation's child, always in a disposable profile.
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--runs", type=int, choices=range(1, 11), default=1)
    parser.add_argument("--settle", type=int, default=5)
    parser.add_argument("--sample", type=int, default=8)
    args = parser.parse_args()
    if not (1 <= args.settle <= 60 and 1 <= args.sample <= 120):
        parser.error("Use --settle 1..60 and --sample 1..120 seconds")
    if platform.system() != "Linux" or not os.getenv("DISPLAY") or not shutil.which("xdotool"):
        parser.error("Use a Linux X11 display with xdotool, for example xvfb-run -a")
    with tempfile.TemporaryDirectory(prefix="vsrustium-measure-") as tmp:
        root = Path(tmp).resolve()
        binary = root / "vsr-app"
        shutil.copyfile(args.executable, binary)
        binary.chmod(0o700)
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        project(root / "workspace")
        results = []
        for run in range(1, args.runs + 1):
            for scenario in ("empty", "project"):
                for mode in (("cold", "warm") if run % 2 else ("warm", "cold")):
                    results.append(measure(root, binary, run, scenario, mode, args))
        print(json.dumps(dict(
            schema=1, kernel=platform.release(), cpu_count=os.cpu_count(),
            method="X11 visible window, 10 ms poll delay. Only executable cache controlled. Process only.",
            page_size=mmap.PAGESIZE, binary_bytes=binary.stat().st_size, binary_sha256=digest,
            project_files=1024, project_bytes=4194304, settle_seconds=args.settle, samples=results,
        ), indent=2))


if __name__ == "__main__":
    main()
