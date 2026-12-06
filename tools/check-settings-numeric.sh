#!/usr/bin/env bash
# Linux/X11 test: verify saved font stepping changes a live child PTY as expected after restart.
# Usage: BIN=/absolute/path/to/purrminal PURRMINAL_NUMERIC_EXPECT=red|green bash SCRIPT OUTPUT_DIR
# Set PURRMINAL_NUMERIC_HISTORY=1 for the optional green history-cap and transient zoom checks.
# Defaults to an authenticated fresh Xvfb display; never run in an ordinary desktop session.
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
umask 077
script="$(realpath "$0")"
repo="$(dirname "$(dirname "$script")")"
export BIN="${BIN:-$repo/target/debug/purrminal}"
if [[ "${PURRMINAL_SETTINGS_TEST_ISOLATED_DISPLAY:-}" != 1 && "${PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env PURRMINAL_SETTINGS_TEST_ISOLATED_DISPLAY=1 xvfb-run -a \
        -s '-screen 0 1380x820x24 -noreset -nolisten tcp' "$script" "$@"
fi
exec python3 - "$@" <<'NUMERIC_FIXTURE'
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import tomllib

def require(condition, issue):
    if not condition:
        raise AssertionError(issue)

def run(args, **extra):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **extra).stdout

def xdo(*args):
    return run(["xdotool", *map(str, args)]).decode().strip()

def eventually(fn, message, seconds=8):
    limit = time.monotonic() + seconds
    while time.monotonic() < limit:
        try:
            value = fn()
        except (OSError, subprocess.CalledProcessError, ValueError):
            value = None
        if value:
            return value
        time.sleep(.12)
    raise RuntimeError(message)

def stable_state(path):
    """Kernel TIOCGWINSZ, not a pixel estimate. Wait for four identical samples."""
    prev, count = None, 0
    def sample():
        nonlocal prev, count
        record = json.loads(path.read_text())
        require(record["size"][0] > 0 and record["size"][1] > 0, record)
        count = count + 1 if record == prev else 1
        prev = record
        return record if count >= 4 else None
    return eventually(sample, "pty size never stabilized")

def snapshot(window, path):
    with path.open("wb") as stream:
        subprocess.run(["import", "-window", str(window), "-strip", "png:-"],
                       stdout=stream, stderr=subprocess.PIPE, check=True)
    return path

def ocr(path, font=False):
    if font:
        pixels = run(["convert", str(path), "-crop", "53x30+803+482", "+repage",
                       "-resize", "400%", "-colorspace", "Gray", "-negate",
                       "-bordercolor", "white", "-border", "10", "png:-"])
        return "".join(c for c in run(["tesseract", "stdin", "stdout", "--psm", "7",
                         "-c", "tessedit_char_whitelist=0123456789"], input=pixels).decode()
                       if c.isdigit())
    return " ".join(run(["tesseract", str(path), "stdout", "--psm", "11"]).decode().split())

def click(window, x, y):
    require(xdo("getwindowfocus") == str(window), "Tabby lost focus")
    xdo("mousemove", "--window", window, x, y, "click", 1)

def font_label(window, out, filename, expected):
    def current():
        img = snapshot(window, out / filename)
        return True if ocr(img, font=True) == str(expected) and "Fontsize" in ocr(img).replace(" ", "") else None
    eventually(current, f"Settings did not contain font size {expected}: {out / filename}")

def open_settings(app_window, out, filename, expected):
    xdo("key", "--clearmodifiers", "ctrl+comma")
    font_label(app_window, out, filename, expected)

def dismiss_settings(window, out, filename):
    xdo("key", "--clearmodifiers", "ctrl+comma")
    eventually(lambda: "TEST" in ocr(snapshot(window, out / filename)),
               "Synthetic PTY screen did not return after closing Settings")


def locate_word(path, label, low_x, high_x):
    rows = run(["tesseract", str(path), "stdout", "--psm", "11", "tsv"]).decode().splitlines()
    for row in rows[1:]:
        fields = row.split("\t", 11)
        if len(fields) == 12 and fields[-1].strip().casefold() == label.casefold():
            x, y, w, h = map(int, fields[6:10])
            if low_x < x < high_x:
                return x + w // 2, y + h // 2
    return None

def zoom_and_history(window, state, raw, cfg, out, saved, restart):
    # This opt-in native gate must be separate from red baseline work.
    xdo("key", "--clearmodifiers", "--repeat", "8", "--delay", "100", "ctrl+equal")
    zoomed = stable_state(state)
    require(zoomed["size"][:2] != restart["size"][:2], "Temporary zoom did not resize PTY")
    require(raw.read_bytes() == b"", "Zoom keys leaked into PTY")

    open_settings(window, out, "05-zoom-settings.png", int(saved["appearance"]["font_size"]))
    tx, ty = eventually(lambda: locate_word(snapshot(window, out / "05-zoom-settings.png"),
                              "Terminal", 0, 210), "Terminal navigation not rendered")
    click(window, tx, ty)
    _, sy = eventually(lambda: locate_word(snapshot(window, out / "06-history-before.png"),
                             "Scrollback", 210, 600), "Scrollback control not rendered")
    # Same right-side stepper column as Appearance (x=875 at 1280 px); the row
    # centre is slightly below the label since the row has a hint line.
    click(window, 875, sy + 9)
    eventually(lambda: "Save changes" in ocr(snapshot(window, out / "07-history-edited.png")),
               "Scrollback change did not make Settings dirty")
    click(window, 116, 701)

    def saved_cap():
        now = tomllib.loads(cfg.read_text())
        return now if now["terminal"]["scrollback_lines"] == 1000000 else None
    after = eventually(saved_cap, "Explicit history + did not save cap 1000000")
    require(after["appearance"]["font_size"] == saved["appearance"]["font_size"],
            "Temporary zoom leaked into persisted settings")
    require(after["profiles"] == saved["profiles"] and after["hotkeys"] == saved["hotkeys"],
            "Unrelated profile/hotkeys changed from history edit")
    dismiss_settings(window, out, "08-zoom-after-history.png")
    after_edit = stable_state(state)
    require(after_edit == zoomed, {"problem": "Unrelated edit reset temporary zoom",
                                   "zoomed": zoomed, "after_edit": after_edit})
    xdo("key", "--clearmodifiers", "ctrl+0")
    after_reset = stable_state(state)
    require(after_reset == restart, {"problem": "Reset did not restore configured font",
                                     "restart": restart, "after_reset": after_reset})
    require(raw.read_bytes() == b"", "Settings/zoom typed into PTY")
    return {"raw_history_before": saved["terminal"]["scrollback_lines"], "raw_history_after": 1000000,
            "zoomed": zoomed["size"], "after_unrelated": after_edit["size"], "after_reset": after_reset["size"]}

PROBE = r'''
import fcntl
import json
import os
from pathlib import Path
import select
import struct
import sys
import termios
import tty

state, raw, stop = map(Path, sys.argv[1:])
fd = sys.stdin.fileno()
tty.setraw(fd)
with raw.open("ab", buffering=0) as capture:
    os.write(1, b"\x1b]0;Numeric fixture\x07TEST\r\n")
    prev = None
    while not stop.exists():
        size = struct.unpack("HHHH", fcntl.ioctl(fd, termios.TIOCGWINSZ, b"\0" * 8))
        if size != prev:
            record = state.with_suffix(".pending")
            record.write_text(json.dumps({"pid": os.getpid(), "size": size}))
            record.replace(state)
            prev = size
        if select.select([fd], [], [], .04)[0]:
            chunk = os.read(fd, 4096)
            if not chunk:
                break
            capture.write(chunk)
'''

CONFIG = b"""version = 1
default_profile = "local:numeric-fixture"

[appearance]
font = "DejaVu Sans Mono"
font_size = 48.0

[hotkeys]
split-right = ["Ctrl-Shift-S"]

[terminal]
scrollback_lines = 4294967295

[[profiles]]
id = "local:numeric-fixture"
name = "Numeric fixture"
type = "local"

[profiles.options]
command = "/bin/false"
"""

def main():
    require(len(sys.argv) <= 2, "Usage: check-settings-numeric.sh [OUTPUT_DIR]")
    require(os.environ.get("PURRMINAL_SETTINGS_TEST_ISOLATED_DISPLAY") == "1"
            or os.environ.get("PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY") == "1",
            "Run on a dedicated X11 display, not a user desktop")
    require(os.environ.get("DISPLAY") and os.environ.get("XAUTHORITY") and
            os.access(os.environ["XAUTHORITY"], os.R_OK), "Authenticated X11 required")
    run(["xdpyinfo"])
    require(os.environ.get("AUDIT_BIN") or os.environ.get("BIN"), "Set BIN or AUDIT_BIN")
    binary = Path(os.environ.get("AUDIT_BIN") or os.environ["BIN"]).resolve()
    require(binary.is_file() and os.access(binary, os.X_OK), "Missing executable binary")
    expected = os.environ.get("PURRMINAL_NUMERIC_EXPECT", "green")
    require(expected in ("red", "green"), "PURRMINAL_NUMERIC_EXPECT must be red or green")
    steps = int(os.environ.get("PURRMINAL_NUMERIC_STEPS", "1"))
    require(1 <= steps <= 8, "PURRMINAL_NUMERIC_STEPS bounded to 1–8")
    out = (Path(sys.argv[1]) if len(sys.argv) == 2 else
           Path(tempfile.mkdtemp(prefix="tabby-settings-numeric-evidence."))).resolve()
    out.mkdir(parents=True, exist_ok=True)
    require(not (out / "summary.json").exists(), "Use a fresh output directory")
    with tempfile.TemporaryDirectory(prefix="tabby-settings-numeric-fixture.") as tmp:
        root = Path(tmp)
        env = os.environ.copy()
        for k in ("WAYLAND_DISPLAY", "PURRMINAL_VAULT", "PURRMINAL_VAULT_PASSPHRASE"):
            env.pop(k, None)
        for k, name in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                        ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                        ("XDG_RUNTIME_DIR", "runtime")]:
            p = root / name
            p.mkdir(mode=0o700)
            env[k] = str(p)
        cfg = root / "settings.toml"
        cfg.write_bytes(CONFIG)
        probe = root / "probe.py"
        probe.write_text(PROBE)
        env.update(PURRMINAL_CONFIG=str(cfg), PURRMINAL_SIZE="1280x740", SHELL="/bin/false")
        app = None
        stop = None

        def launch(label):
            nonlocal app, stop
            require(app is None, "Close prior fixture before starting a new one")
            state, raw, stop = (root / (label + "." + suffix) for suffix in ("json", "raw", "stop"))
            with (out / (label + ".app.log")).open("wb") as stream:
                app = subprocess.Popen([str(binary), "-e", sys.executable, str(probe), str(state),
                                        str(raw), str(stop)], env=env, stdout=stream, stderr=subprocess.STDOUT)
            wid = eventually(lambda: xdo("search", "--onlyvisible", "--pid", app.pid,
                                         "--name", "Purrminal$").splitlines(),
                             "No window for this fixture application", seconds=20)
            require(len(wid) == 1, wid)
            window = wid[0]
            xdo("windowfocus", "--sync", window)
            geometry = run(["xwininfo", "-id", window]).decode()
            require("Width: 1280" in geometry and "Height: 740" in geometry, geometry)
            time.sleep(.4)
            return window, state, raw

        def shutdown():
            nonlocal app, stop
            if app is not None:
                # Ask the synthetic child to exit first. Backup kill targets only our app.
                stop.touch()
                try:
                    app.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    app.terminate()
                    try:
                        app.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        app.kill()
                        app.wait(timeout=3)
                app = None

        try:
            win, state, raw = launch("live")
            before = stable_state(state)
            require(cfg.read_bytes() == CONFIG, "Starting app rewrote config")
            open_settings(win, out, "01-font-before.png", 48)
            for _ in range(steps):
                click(win, 875, 497)
                time.sleep(.16)
            font_label(win, out, "02-font-edited.png", 48 + steps)
            require(cfg.read_bytes() == CONFIG, "Editing before Save rewrote config")
            click(win, 116, 701)
            wanted = float(48 + steps)
            saved = eventually(lambda: (c if (c := tomllib.loads(cfg.read_text()))["appearance"]["font_size"]
                                        == wanted else None), "Font change was not saved")
            old = tomllib.loads(CONFIG.decode())
            require(saved["default_profile"] == old["default_profile"], saved["default_profile"])
            require(saved["hotkeys"]["split-right"] == old["hotkeys"]["split-right"], saved["hotkeys"])
            require(saved["terminal"]["scrollback_lines"] == 4294967295,
                    "Unrelated raw scrollback setting was silently rewritten")
            old_profile, new_profile = old["profiles"][0], saved["profiles"][0]
            require(len(saved["profiles"]) == 1 and all(new_profile[k] == old_profile[k]
                    for k in ("id", "name", "type"))
                    and new_profile["options"]["command"] == old_profile["options"]["command"],
                    "Unrelated local profile changed")
            saved_bytes = cfg.read_bytes()
            dismiss_settings(win, out, "03-font-live-terminal.png")
            live = stable_state(state)
            require(live["pid"] == before["pid"], "Live font change replaced the PTY child")
            require(raw.read_bytes() == b"", "Settings keystrokes leaked into original PTY")
            xdo("key", "--clearmodifiers", "f")
            eventually(lambda: raw.read_bytes() == b"f", "Fixture caret/focus did not return to live PTY")
            shutdown()
            win2, state2, raw2 = launch("restart")
            restart = stable_state(state2)
            require(restart["pid"] != live["pid"], "Fixture restart did not create a fresh PTY")
            snapshot(win2, out / "04-font-restarted-terminal.png")
            require(raw2.read_bytes() == b"", "Restart unexpectedly wrote to child")
            require(cfg.read_bytes() == saved_bytes, "Restart rewrote config")
            dims = {k: v["size"] for k,v in [("initial", before), ("live", live), ("restart", restart)]}
            require(dims["restart"][:2] != dims["initial"][:2],
                    f"Fixture grid is not discriminating at this size; rerun both with PURRMINAL_NUMERIC_STEPS=3: {dims}")
            equal = dims["live"] == dims["restart"]
            if expected == "green":
                require(equal, {"problem": "Live and restarted TIOCGWINSZ differ", **dims})
            else:
                require(not equal and dims["live"] == dims["initial"],
                        {"problem": "Expected old font clamp mismatch was not observed", **dims})
            summary = {"expected": expected, "font": [48, 48+steps],
                       "winsize_fields": ["rows", "columns", "xpixel", "ypixel"], **dims,
                       "raw_ptys": {"live": "66", "restart": ""}, "raw_scrollback_retained": 4294967295}
            if os.environ.get("PURRMINAL_NUMERIC_HISTORY") == "1":
                require(expected == "green", "History+zoom gate is green-only")
                summary["history_zoom"] = zoom_and_history(win2, state2, raw2, cfg, out, saved, restart)
            (out / "summary.json").write_text(json.dumps(summary, sort_keys=True) + "\n")
            print(json.dumps(summary, sort_keys=True))
        finally:
            shutdown()

if __name__ == "__main__":
    main()
NUMERIC_FIXTURE
