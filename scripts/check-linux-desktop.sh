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
import signal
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


@contextmanager
def queued_input(proc):
    # Queue real X11 events while only our test editor is stopped. This models
    # a slow UI frame that receives typing, a group switch and Save together.
    proc.send_signal(signal.SIGSTOP)
    try:
        yield
    finally:
        proc.send_signal(signal.SIGCONT)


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

    sibling = work / "sibling.txt"
    sibling.write_bytes(b"independent\n")
    target.write_bytes(contents(""))

    def check_files(proc, left, right, description):
        try:
            wait_for(proc, lambda: target.read_bytes() == contents(left)
                     and sibling.read_bytes() == right, description)
        except TimeoutError as error:
            raise AssertionError(
                f"{description}: left={target.read_bytes()!r}, right={sibling.read_bytes()!r}, "
                f"backups={backups(profile, target)!r}, {backups(profile, sibling)!r}"
            ) from error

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

        # Open a second file in a right-hand editor. The first file has a
        # Unicode name and a BOM. The second uses plain UTF-8 with LF.
        key("ctrl+2")
        with queued_input(proc):
            key("ctrl+p")
            xdo("type", "--delay", 30, "sibling.txt")
            key("Return")
            xdo("type", "--delay", 25, "new ")
        wait_for(proc, lambda: backups(profile, sibling) == ["new independent\n"]
                 and backups(profile, target) == [],
                 "Quick Open routed immediate typing to the selected file")
        with queued_input(proc):
            prefix("right ")
            key("ctrl+1")
            prefix("left ")
            key("ctrl+s")
        check_files(proc, "left rescued edited ", b"independent\n",
                    "Ctrl+1 and Save wrote the left document only")
        wait_for(proc, lambda: backups(profile, sibling) == ["right new independent\n"]
                 and backups(profile, target) == [],
                 "queued typing stayed in the right draft after saving the left file")
        key("ctrl+2")
        key("ctrl+s")
        check_files(proc, "left rescued edited ", b"right new independent\n",
                    "Ctrl+2 and Save wrote the right document only")
        # Click the physical panes to exercise the same routing as the keyboard.
        for x, edit in [(515, "one "), (1090, "two ")]:
            xdo("mousemove", "--window", xdo("getwindowfocus"), x, 116, "click", "1")
            prefix(edit)
        key("ctrl+k")
        key("s")
        check_files(proc, "one left rescued edited ", b"two right new independent\n",
                    "mouse clicks kept both panes in place and Save All wrote both documents")

    # Use a separate profile so the original recovery test keeps its bindings.
    shortcut_profile = root / "keybinding profile"
    prefs = shortcut_profile / "config/User"
    prefs.mkdir(parents=True)
    (prefs / "settings.json").write_bytes((user / "settings.json").read_bytes())
    bindings = prefs / "keybindings.json"
    bindings.write_text("[]")
    expected = [
        {"key": "ctrl+p", "command": "-workbench.action.quickOpen"},
        {"key": "ctrl+alt+k ctrl+alt+p", "command": "workbench.action.quickOpen"},
    ]
    chosen = work / "assigned.txt"
    chosen.write_bytes(b"shortcut test\n")
    originals = target.read_bytes(), sibling.read_bytes()
    with editor(root, shortcut_profile, work) as proc:
        key("ctrl+k")
        key("ctrl+s")
        xdo("type", "--delay", 35, "workbench.action.quickOpen")
        key("Return")
        xdo("type", "--delay", 35, "ctrl+alt+k ctrl+alt+p")
        key("Return")
        wait_for(proc, lambda: json.loads(bindings.read_bytes()) == expected,
                 "keyboard editor changed exactly the selected command")
        key("ctrl+alt+k")
        key("ctrl+alt+p")
        xdo("type", "--delay", 30, chosen.name)
        key("Return")
        prefix("assigned ")
        key("ctrl+s")
        wait_for(proc, lambda: chosen.read_bytes() == b"assigned shortcut test\n",
                 "new chord opened the expected file without a restart")
        if originals != (target.read_bytes(), sibling.read_bytes()):
            raise RuntimeError("Changing a shortcut modified another file")

    # Exercise Quit in the same X11 batch as the last text. The dirty file
    # is created by input already delivered to the editor before it closes.
    last_file = work / "проверка ввода.txt"
    before = "original\r\nЗдравствуйте, 世界\r\n"
    after = "last " + before
    for mode in ("onExit", "off"):
        quit_profile = root / f"quit {mode}"
        config = quit_profile / "config/User/settings.json"
        config.parent.mkdir(parents=True)
        config.write_text(json.dumps({
            "update.mode": "none", "files.autoSave": "off", "files.hotExit": mode,
        }))
        last_file.write_bytes(before.encode("utf-8-sig"))
        with editor(root, quit_profile, last_file) as proc:
            key("ctrl+Home")
            with queued_input(proc):
                key("ctrl+q")
                xdo("type", "--delay", 25, "last ")
            if mode == "onExit":
                if proc.wait(timeout=15) != 0:
                    raise RuntimeError("Hot Exit failed to close the editor")
                if (last_file.read_bytes() != before.encode("utf-8-sig")
                        or backups(quit_profile, last_file) != [after]):
                    raise RuntimeError("Hot Exit lost the final edit or wrote the file")
            else:
                time.sleep(1.5)
                if proc.poll() is not None or last_file.read_bytes() != before.encode("utf-8-sig"):
                    raise RuntimeError("Quit bypassed the prompt with Hot Exit disabled")
                key("Escape")
                key("ctrl+s")
                wait_for(proc, lambda: last_file.read_bytes() == after.encode("utf-8-sig"),
                         "cancelling Quit preserved the final edit with Hot Exit off")
        if mode == "onExit":
            with editor(root, quit_profile, work) as proc:
                key("ctrl+s")
                wait_for(proc, lambda: last_file.read_bytes() == after.encode("utf-8-sig"),
                         "a new window recovered the final edit after Ctrl+Q")
                wait_for(proc, lambda: backups(quit_profile, last_file) == [],
                         "saving the recovered document cleared its backup")
PY
