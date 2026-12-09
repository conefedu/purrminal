#!/usr/bin/env python3
"""Check the Telnet receive selector in the native Connections editor on a private Xvfb."""
import argparse
import copy
import os
from pathlib import Path
import re
import select
import socket
import subprocess as sp
import sys
import tempfile
import time
import tomllib

ROOT = Path(__file__).resolve().parents[1]
LOCAL, REMOTE = "local:default", "telnet:editor-fixture"


def require(test, message):
    if not test:
        raise RuntimeError(message)


def imported(importer, port, hex_output):
    # Only a literal local idle program and a synthetic loopback endpoint.
    # Use stdout so this also works as a read-only, display-free fixture check.
    mode = ", outputMode: hex" if hex_output else ""
    source = f"""language: en-US
recoverTabs: false
terminal: {{profile: '{LOCAL}'}}
profiles:
  - {{id: '{LOCAL}', type: local, name: Local fixture, options: {{command: /bin/cat}}}}
  - id: '{REMOTE}'
    type: telnet
    name: Receive fixture
    icon: flask
    color: '#368abd'
    options: {{host: '127.0.0.1', port: {port}, inputMode: readline-hex, inputNewlines: cr, outputNewlines: lf{mode}}}
"""
    out = sp.run([importer, "/dev/stdin", "-"], input=source, text=True,
                 capture_output=True, check=True, timeout=10).stdout
    cfg = tomllib.loads(out)
    profiles = cfg["profiles"]
    require(cfg["default_profile"] == LOCAL and len(profiles) == 2, "unexpected fixture default/catalog")
    local, remote = [next(p for p in profiles if p["id"] == id_) for id_ in (LOCAL, REMOTE)]
    require(local["type"] == "local" and local["options"]["command"] == "/bin/cat"
            and not local["options"].get("args") and not local["options"].get("env"),
            "fixture must start only the idle local process")
    opt = remote["options"]
    require(remote["type"] == "telnet" and remote["icon"] == "flask"
            and remote["color"] == "#368abd" and opt["host"] == "127.0.0.1" and opt["port"] == port
            and opt["input_mode"] == "readline-hex" and opt["input_newlines"] == "lf"
            and opt["output_newlines"] == "cr" and opt.get("output_mode", "normal") ==
            ("hex" if hex_output else "normal"), "unexpected imported Telnet fixture")
    return out, cfg


def same_except_receive(original, actual, expected):
    def normalized(cfg):
        cfg = copy.deepcopy(cfg)
        target = [p for p in cfg["profiles"] if p["id"] == REMOTE]
        require(len(target) == 1, "missing or ambiguous fixture profile")
        options = target[0]["options"]
        return cfg, options.pop("output_mode", "normal")
    before, _ = normalized(original)
    after, value = normalized(actual)
    return before == after and value == expected


def displayed(ocr, mode):
    words = re.sub("[^a-z]", "", ocr.lower())
    label = {"hex": "hexbytes", "normal": "terminaltext"}[mode]
    return all(s in words for s in ("editconnection", "receivedisplay", label))


def self_test(importer):
    _, original = imported(importer, 42423, True)
    _, normal = imported(importer, 42423, False)
    require(same_except_receive(original, normal, "normal"), "valid normal receipt rejected")
    require(same_except_receive(normal, original, "hex"), "valid hex receipt rejected")
    require(not same_except_receive(original, original, "normal"), "no-op accepted as toggle")
    for mutate in (
        lambda c: c.update(default_profile=REMOTE),
        lambda c: c["profiles"][-1]["options"].update(input_mode="normal"),
        lambda c: c["profiles"][-1]["options"].update(output_newlines="lf"),
        lambda c: c["profiles"][-1].update(color="changed"),
        lambda c: c["profiles"].reverse(),
    ):
        corrupted = copy.deepcopy(normal)
        mutate(corrupted)
        require(not same_except_receive(original, corrupted, "normal"), "collateral edit accepted")
    require(displayed("EDIT CONNECTION\nRECEIVE DISPLAY\n‹ Hex bytes ›", "hex"), "hex label missing")
    require(not displayed("EDIT CONNECTION\nInput mode: Hex on Enter", "hex"), "wrong field accepted")
    require(not displayed("Edit connection\nReceive display: Terminal text", "hex"), "wrong value accepted")
    print("PASS fixture-only: real imports and positive/negative TOML and label receipts (no GUI)")


def eventually(label, probe, app, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        require(app.poll() is None, f"app exited during {label}")
        value = probe()
        if value:
            return value
        time.sleep(.12)
    raise RuntimeError(f"timeout: {label}")


def drive(binary, importer):
    root = Path(os.environ["HOME"]).parent
    require(os.environ.get("XAUTHORITY") == str(root / "display.auth")
            and re.fullmatch(r":\d+(\.\d+)?", os.environ.get("DISPLAY", "")),
            "expected private authenticated Xvfb")
    path = Path(os.environ["PURRMINAL_CONFIG"])
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as guard:
        # A mistakenly triggered 'Save & connect' must fail the test, not talk
        # to a real device. The guard keeps this ephemeral port for both launches.
        guard.bind(("127.0.0.1", 0))
        guard.listen(4)
        source, baseline = imported(importer, guard.getsockname()[1], True)
        with path.open("x", encoding="utf-8") as f:
            f.write(source)

        for first, before, after in ((True, "hex", "normal"), (False, "normal", "hex")):
            disk_before = path.read_bytes()
            with sp.Popen([binary], stdin=sp.DEVNULL, stdout=sp.DEVNULL, stderr=sp.DEVNULL) as app:
                try:
                    def own_window():
                        result = sp.run(["xdotool", "search", "--all", "--onlyvisible", "--pid",
                                         str(app.pid), "--name", "Purrminal$"], capture_output=True,
                                        text=True, timeout=3)
                        ids = result.stdout.split()
                        return ids[0] if result.returncode == 0 and len(ids) == 1 else None
                    window = eventually("one visible application window", own_window, app, 20)
                    sp.run(["xdotool", "windowfocus", "--sync", window], check=True, timeout=4)
                    sp.run(["xdotool", "mousemove", "0", "0"], check=True, timeout=3)

                    def key(*keys):
                        focus = sp.check_output(["xdotool", "getwindowfocus"], text=True, timeout=3)
                        require(focus.strip() == window, "lost focus before synthetic key")
                        sp.run(["xdotool", "key", "--clearmodifiers", "--delay", "80", *keys],
                               check=True, timeout=5)

                    def visible(mode):
                        def recognize():
                            shot = sp.check_output(["import", "-window", window, "png:-"], timeout=5)
                            scaled = sp.run(["convert", "png:-", "-resize", "200%", "-colorspace",
                                             "gray", "-negate", "-normalize", "png:-"], input=shot,
                                            capture_output=True, check=True, timeout=5).stdout
                            ocr = sp.run(["tesseract", "stdin", "stdout", "-l", "eng", "--psm", "11"],
                                         input=scaled, capture_output=True, check=True, timeout=8)
                            return displayed(ocr.stdout.decode("utf-8", "replace"), mode)
                        eventually(f"visible receive selector = {mode}", recognize, app, 20)

                    def edit_selected():
                        # Name, group, tags, host, port, send mode, receive display.
                        key("ctrl+e", *(["Tab"] * 6))
                        visible(before)

                    key("ctrl+shift+o")  # only one remote catalog entry
                    edit_selected()
                    if first:
                        key("Left")
                        visible(after)
                        require(path.read_bytes() == disk_before, "draft wrote before save")
                        key("Escape")
                        edit_selected()  # original value must be visible again
                        require(path.read_bytes() == disk_before, "cancel changed the file")
                    key("Right" if first else "space")
                    visible(after)
                    require(path.read_bytes() == disk_before, "unsaved selection changed the file")
                    key("ctrl+s")  # Save, never Save & connect
                    eventually("persist receive mode only",
                               lambda: same_except_receive(baseline, tomllib.loads(path.read_text()), after),
                               app)
                finally:
                    if app.poll() is None:
                        app.terminate()
                        try:
                            app.wait(timeout=5)
                        except sp.TimeoutExpired:
                            app.kill()
            require(not select.select([guard], [], [], .2)[0], "unexpected Telnet connection")
        print("PASS X11: visible draft, cancel and guarded save; restarted app reads the saved mode,")
        print("         toggles it back without changing send mode or other TOML; no Telnet connection")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=ROOT / "target/debug/purrminal")
    parser.add_argument("--importer", type=Path, help="matching purrminal-config-import executable")
    parser.add_argument("--self-test", action="store_true", help="test fixture/receipts only, not GUI")
    args = parser.parse_args()
    binary = args.bin.resolve()
    importer = (args.importer or binary.with_name("purrminal-config-import")).resolve()
    if args.self_test:
        self_test(importer)
        return
    require(binary.is_file() and os.access(binary, os.X_OK), "missing executable --bin")
    with tempfile.TemporaryDirectory(prefix="purr-telnet-editor-") as tmp:
        base = Path(tmp)
        auth = base / "display.auth"
        auth.touch(mode=0o600)
        # Don't inherit the caller's display, user configuration, agent, vault,
        # restoration state, session bus or arbitrary app-specific overrides.
        env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH", "VK_ICD_FILENAMES",
                                          "LIBGL_ALWAYS_SOFTWARE") if k in os.environ}
        for variable, name in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                               ("XDG_DATA_HOME", "data"), ("XDG_STATE_HOME", "state"),
                               ("XDG_CACHE_HOME", "cache"), ("XDG_RUNTIME_DIR", "runtime")):
            (base / name).mkdir(mode=0o700)
            env[variable] = str(base / name)
        env.update(PURRMINAL_CONFIG=str(base / "fixture.toml"), PURRMINAL_NO_RESTORE="1",
                   PURRMINAL_SESSION=str(base / "session.toml"), PURRMINAL_RECENT=str(base / "recent.tsv"),
                   PURRMINAL_SIZE="1200x780", LANG="C.UTF-8", LC_ALL="C.UTF-8", SHELL="/bin/cat",
                   DBUS_SESSION_BUS_ADDRESS="unix:path=" + str(base / "unused-bus"))
        sp.run(["xvfb-run", "-a", "-f", str(auth), "-s", "-screen 0 1380x900x24 -nolisten tcp",
                sys.executable, "-I", str(Path(__file__).resolve()), "_private_xvfb", str(binary),
                str(importer)], env=env, check=True, timeout=240)


if __name__ == "__main__":
    try:
        if len(sys.argv) == 4 and sys.argv[1] == "_private_xvfb":
            drive(sys.argv[2], sys.argv[3])
        else:
            main()
    except (OSError, RuntimeError, sp.SubprocessError) as e:
        sys.exit(f"FAIL: {e}")
