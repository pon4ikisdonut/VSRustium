#!/usr/bin/env bash
# An optional native Wayland client check. Weston owns the only X11 window.
# Requires Weston with the X11 backend and kiosk shell, Xvfb, xauth, xdotool,
# Mesa software rendering and Python 3. Tested on Debian 12 with Weston 10.
set -euo pipefail
binary=$(realpath -- "$1")
[[ -f "$binary" && -x "$binary" ]]
for tool in xvfb-run xauth xdotool weston python3; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
xvfb-run -a -s '-screen 0 1600x1000x24 -nolisten tcp' \
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u WAYLAND_DEBUG -u DBUS_SESSION_BUS_ADDRESS \
    python3 -I -B - "$binary" <<'PY'
from contextlib import contextmanager
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time


@contextmanager
def process(args, root, env, log):
    with log.open("xb") as stream:
        child = subprocess.Popen(
            args, cwd=root, env=env, stdin=subprocess.DEVNULL,
            stdout=stream, stderr=stream,
        )
        try:
            yield child
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)


def wait_for(child, condition, message, log, timeout=15, quiet=False):
    until = time.monotonic() + timeout
    while child.poll() is None and time.monotonic() < until:
        result = condition()
        if result:
            if not quiet:
                print("OK", message, flush=True)
            return result
        time.sleep(0.1)
    with log.open("rb") as stream:
        stream.seek(max(0, log.stat().st_size - 1600))
        print(stream.read().decode("utf-8", "replace"), file=sys.stderr)
    raise RuntimeError(f"Failed {message}, process status {child.poll()}")


def trace(log):
    with log.open("rb") as stream:
        return stream.read(4 * 1024 * 1024)


def painted(log):
    # A cursor also attaches buffers. Require the editor's xdg surface itself.
    wire = trace(log)
    surface = re.search(rb"get_xdg_surface\([^\n]+, (wl_surface[@#]\d+)\)", wire)
    if not surface or b"get_toplevel(" not in wire:
        return False
    attached = wire.find(surface[1] + b".attach(wl_buffer", surface.end())
    if attached >= 0 and surface[1] + b".commit(" in wire[attached:]:
        return surface[1]


def xdo(*args):
    return subprocess.run(
        ["xdotool", *args], capture_output=True, check=True, text=True, timeout=8,
    ).stdout.strip()


def exercise(window, app, path, original, log, surface):
    def send(*args):
        if xdo("getwindowfocus") != window or app.poll() is not None:
            raise RuntimeError("Lost focus or editor process")
        start = log.stat().st_size
        xdo(*args)
        if args[-1] == "ctrl+q":
            return
        # A busy renderer may still be processing the previous shortcut.
        # Distinct keyboard listeners can report the same release serial.
        count = len(args[-1]) if args[0] == "type" else len(args[-1].split("+"))

        def redrawn():
            wire = trace(log)[start:]
            releases = list(re.finditer(rb"wl_keyboard[@#]\d+\.key\((\d+), \d+, \d+, 0\)", wire))
            return (len({item[1] for item in releases}) >= count
                    and surface + b".commit(" in wire[releases[-1].end():])

        wait_for(app, redrawn, f"frame after {args[-1]}", log, quiet=True)

    def key(shortcut):
        send("key", "--clearmodifiers", "--delay", "70", shortcut)

    def saved(expected, message):
        key("ctrl+s")
        try:
            wait_for(app, lambda: path.is_file() and path.read_bytes() == expected, message, log)
        except RuntimeError:
            if path.is_file():
                print("Expected", expected, "found", path.read_bytes()[:256], file=sys.stderr)
            raise

    xdo("windowfocus", "--sync", window)
    xdo("mousemove", "--window", window, "500", "130")
    time.sleep(1)
    key("ctrl+End")
    send("type", "--delay", "70", "m10-20")
    typed = original + b"m10-20"
    saved(typed, "Wayland typing preserves UTF-8 and CRLF")
    key("ctrl+shift+p")
    send("type", "--delay", "50", "Expand Abbreviation")
    key("Return")
    saved(original + b"margin: 10px 20px;", "CSS abbreviation command")
    key("ctrl+z")
    saved(typed, "one Undo restores the abbreviation")
    key("ctrl+a")
    key("ctrl+shift+x")
    # Change the file again so the assertion cannot pass on the previous save.
    key("ctrl+End")
    send("type", "--delay", "70", ";")
    saved(typed + b";", "Ctrl+Shift+X leaves the selection intact")
    key("ctrl+q")
    if app.wait(timeout=15) != 0:
        raise RuntimeError("Editor failed to quit cleanly")
    print("OK Wayland client closed normally")


with tempfile.TemporaryDirectory(prefix="vsr-wayland-") as directory:
    root = Path(directory).resolve()
    runtime = root / "run"
    runtime.mkdir(mode=0o700)
    home = root / "home"
    home.mkdir()
    project = root / "project"
    project.mkdir()
    path = project / "sample.css"
    original = "/* Проверка ввода */\r\n.card {\r\n  ".encode()
    path.write_bytes(original)
    profile = root / "profile"
    user = profile / "config/User"
    user.mkdir(parents=True)
    (user / "settings.json").write_text(
        '{"update.mode":"none","files.autoSave":"off","files.hotExit":"off"}', encoding="utf-8",
    )
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("XDG_", "GIT_", "VSRUSTIUM_"))}
    env.update(HOME=str(home), XDG_RUNTIME_DIR=str(runtime), LIBGL_ALWAYS_SOFTWARE="1")
    socket = "wayland-vsr"
    server_log, client_log = root / "weston.log", root / "client.log"
    command = [
        "weston", "--no-config", "--idle-time=0", "--backend=x11-backend.so",
        "--shell=kiosk-shell.so", "--socket=" + socket, "--width=1360", "--height=840",
        "--use-pixman",
    ]
    with process(command, root, env, server_log) as server:
        def output():
            if (runtime / socket).is_socket():
                return re.search(rb"x11 output 1360x840, window id (\d+)", trace(server_log))

        window = wait_for(server, output, "private Weston output", server_log)[1].decode()
        if "1360x840" not in xdo("getwindowgeometry", window):
            raise RuntimeError("Unexpected compositor geometry")
        env.pop("DISPLAY", None)
        env.pop("XAUTHORITY", None)
        env.update(
            WAYLAND_DISPLAY=socket, XDG_SESSION_TYPE="wayland", WAYLAND_DEBUG="client",
            VSRUSTIUM_USER_DATA_DIR=str(profile), GIT_CEILING_DIRECTORIES=str(root),
            GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1",
        )
        with process([sys.argv[1], path], project, env, client_log) as app:
            surface = wait_for(app, lambda: painted(client_log),
                               "native Wayland frame without DISPLAY", client_log, 45)
            exercise(window, app, path, original, client_log, surface)
PY
