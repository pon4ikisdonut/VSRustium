#!/usr/bin/env bash
# Drive a dedicated X11 display and isolated profile. No input goes to a desktop session.
set -euo pipefail
binary=$(realpath -- "$1")
[[ -f "$binary" && -x "$binary" ]]
xvfb-run -a -s '-screen 0 1600x1000x24 -nolisten tcp' \
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET LIBGL_ALWAYS_SOFTWARE=1 \
    python3 -B - "$binary" <<'PY'
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def xdo(*args, check=True):
    result = subprocess.run(
        ["xdotool", *map(str, args)], capture_output=True, timeout=10, check=check, text=True,
    )
    return result.stdout.strip()


def wait_for(proc, test, description, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"Editor exited with status {proc.returncode} during {description}")
        if test():
            print("OK", description, flush=True)
            return
        time.sleep(0.05)
    raise TimeoutError(description)


@contextmanager
def editor(root, profile, target):
    env = dict(os.environ, VSRUSTIUM_USER_DATA_DIR=str(profile), GIT_CEILING_DIRECTORIES=str(root))
    for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
        env.pop(key, None)
    with subprocess.Popen([sys.argv[1], target], cwd=root, env=env, stdin=subprocess.DEVNULL) as proc:
        try:
            def windows():
                return xdo("search", "--onlyvisible", "--pid", proc.pid, check=False).splitlines()

            wait_for(proc, windows, "visible editor window", timeout=30)
            window = windows()[0]
            xdo("windowfocus", "--sync", window)
            time.sleep(0.75)
            if xdo("getwindowfocus") != window:
                raise RuntimeError("Lost focus before keyboard test")
            xdo("mousemove", "--window", window, 515, 116, "click", "1")
            time.sleep(0.15)
            yield proc
        finally:
            # Simulate a process interruption after the checkpoint. A normal
            # window close would save the session again and hide a missing backup.
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def key(keys):
    xdo("key", "--clearmodifiers", "--delay", 50, keys)
    time.sleep(0.12)


def prefix(text):
    key("ctrl+End")
    key("ctrl+Home")
    xdo("type", "--delay", 25, text)
    time.sleep(0.12)


def backups(profile, target):
    files = list((profile / "data/sessions-v1").glob("*.json"))
    if len(files) != 1:
        return None
    session = json.loads(files[0].read_bytes())
    editors = [tab["Editor"] for _, tab in session["tabs"] if isinstance(tab, dict) and "Editor" in tab]
    matching = [editor for editor in editors if editor["path"] == str(target)]
    if len(matching) != 1:
        return None
    return [editor["backup"]["text"] for editor in matching if editor["backup"]]


with tempfile.TemporaryDirectory(prefix="vsr-desktop-") as temp:
    root = Path(temp).resolve()
    work = root / "Пример проекта"
    work.mkdir()
    target = work / "заметка 1.txt"
    profile = root / "профиль"
    user = profile / "config/User"
    user.mkdir(parents=True)
    (user / "settings.json").write_text('{"update.mode":"none","files.autoSave":"off"}')

    def contents(prefix):
        return (prefix + "example\r\nпривет, 世界\r\n").encode("utf-8-sig")

    target.write_bytes(contents(""))
    with editor(root, profile, target) as proc:
        prefix("edited ")
        key("ctrl+s")
        wait_for(proc, lambda: target.read_bytes() == contents("edited "),
                 "Ctrl+S preserved BOM, CRLF, Unicode path and text")
        prefix("rescued ")
        wait_for(proc, lambda: any(t.startswith("rescued edited example") for t in backups(profile, target) or []),
                 "checkpoint contains the unsaved edit")
        if target.read_bytes() != contents("edited "):
            raise RuntimeError("An unsaved edit changed the file on disk")

    with editor(root, profile, work) as proc:
        key("ctrl+s")
        wait_for(proc, lambda: target.read_bytes() == contents("rescued edited "),
                 "opening the folder restored the edit into the correct document")
        wait_for(proc, lambda: backups(profile, target) == [], "saved document cleared its backup")
PY
