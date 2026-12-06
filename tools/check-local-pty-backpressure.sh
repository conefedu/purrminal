#!/usr/bin/env bash
# Native Linux/X11 acceptance for local PTY write/cancel backpressure.
# Usage: AUDIT_BIN=/absolute/path/to/purrminal tools/check-local-pty-backpressure.sh [output-dir]
# Defaults: green expectations, run normal/kill-only/close-full.
# Override: AUDIT_EXPECT=red, PURRMINAL_PTY_SCENARIO=normal|kill-only|close-full|all.
# Use the warm run-vector.sh wrapper in loopback-only environments without Unix X sockets.
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
umask 077
script="$(realpath "$0")"
case "$#" in 0|1) ;; *) printf 'Usage: %s [output-dir]\n' "$script" >&2; exit 2 ;; esac
if [[ "${1:-}" == "--help" ]]; then
    sed -n '2,6p' "$script"
    exit 0
fi
root="$(dirname "$(dirname "$script")")"
export AUDIT_BIN="$(realpath "${AUDIT_BIN:-${BIN:-$root/target/debug/purrminal}}")"
if [[ ! -x "$AUDIT_BIN" ]]; then printf 'Missing executable: %s\n' "$AUDIT_BIN" >&2; exit 2; fi
export AUDIT_EXPECT="${AUDIT_EXPECT:-green}"
export PURRMINAL_PTY_SCENARIO="${PURRMINAL_PTY_SCENARIO:-all}"
case "$AUDIT_EXPECT" in red|green) ;; *) printf 'AUDIT_EXPECT must be red or green\n' >&2; exit 2 ;; esac
case "$PURRMINAL_PTY_SCENARIO" in all|normal|kill-only|close-full) ;; *) printf 'Unknown PURRMINAL_PTY_SCENARIO\n' >&2; exit 2 ;; esac

# Never send xdotool events to an interactive display by accident.
if [[ "${PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY=1 xvfb-run -a \
              -s '-screen 0 1380x820x24 -nolisten tcp' "$script" "$@"
fi
: "${DISPLAY:?Need isolated X11 DISPLAY}"
: "${XAUTHORITY:?Need isolated X11 XAUTHORITY}"
[[ -r "$XAUTHORITY" ]]
xdpyinfo >/dev/null
command -v xdotool >/dev/null
python3 -c 'import tkinter'
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE

out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-local-backpressure.out.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
# An outer Xvfb wrapper may already have created diagnostics such as xvfb.log.
for name in normal kill-only close-full summary.jsonl; do
    if [[ -e "$out/$name" || -L "$out/$name" ]]; then
        printf 'Output already contains %s: %s\n' "$name" "$out" >&2
        exit 2
    fi
done
fixture="$(mktemp -d "${TMPDIR:-/tmp}/tabby-local-backpressure.src.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT
cat >"$fixture/probe-child.py" <<'PTY_CHILD'
import array
import fcntl
import os
import pathlib
import select
import signal
import termios
import time
import tty

root = pathlib.Path(os.environ["CLOSE_AUDIT_ROOT"])

def report(name, data):
    path = root / name
    tmp = path.with_suffix(path.suffix + ".next")
    tmp.write_text(str(data))
    tmp.replace(path)

roles = ["left", "right", "new"] if os.environ.get("AUDIT_EXPECT") == "green" else ["left", "right"]
for role in roles:
    try:
        raw = (root / f"{role}.raw").open("xb", buffering=0)
        break
    except FileExistsError:
        pass
else:
    raise RuntimeError("unexpected third synthetic PTY")

tty.setraw(0)
attrs = termios.tcgetattr(0)
attrs[6][termios.VEOF] = b"\x04"
termios.tcsetattr(0, termios.TCSANOW, attrs)
assert termios.tcgetattr(0)[6][termios.VEOF][0] == 4

def on_hup(_sig, _frame):
    report(f"{role}.hup", time.monotonic_ns())
    # Deliberately outlast portable-pty's grace period for this local test.

signal.signal(signal.SIGHUP, on_hup)
report(f"{role}.pid", os.getpid())
report(f"{role}.veof", 4)
os.write(1, (role.upper() + " DISPOSABLE PTY\r\n").encode())
held = False
size = None
while True:
    next_size = tuple(os.get_terminal_size(0))
    if next_size != size:
        report(f"{role}.size", next_size)
        size = next_size
    if role == "left" and not held and (root / "hold").exists():
        start = time.monotonic_ns()
        limit = start + int((root / "hold").read_text()) * 1_000_000
        held = True
        report("left.hold", start)
        kernel_reported = False
        while time.monotonic_ns() < limit:
            pending = array.array("i", [0])
            fcntl.ioctl(0, termios.FIONREAD, pending, True)
            if pending[0] and not kernel_reported:
                report("left.kernel", f"{time.monotonic_ns()} {pending[0]}")
                kernel_reported = True
            time.sleep(0.002)
        report("left.release", time.monotonic_ns())
    if select.select([0], [], [], 0.003)[0]:
        b = os.read(0, 65536)
        if not b:
            break
        raw.write(b)
        report(f"{role}.recv", time.monotonic_ns())
PTY_CHILD
cat >"$fixture/clipboard.py" <<'PTY_CLIPBOARD'
import pathlib,sys,tkinter as tk
root=tk.Tk()
root.withdraw()
root.clipboard_clear()
root.clipboard_append(pathlib.Path(sys.argv[1]).read_text())
root.update()
pathlib.Path(sys.argv[2]).touch()
root.mainloop()
PTY_CLIPBOARD
python3 - "$out" "$fixture" <<'PTY_HARNESS' | tee "$out/summary.jsonl"
"""Measure local backpressure on an isolated Linux split with disposable PTYs."""
import ast
import hashlib
import json
import os
import pathlib
import signal
import subprocess
import sys
import time

root = pathlib.Path(sys.argv[1])
here = pathlib.Path(sys.argv[2])
env0 = os.environ.copy()
expected = env0["AUDIT_EXPECT"]
latency_limit_ms = float(env0.get("PURRMINAL_PTY_RIGHT_KEY_MAX_MS", "150"))
assert 10 <= latency_limit_ms <= 500
payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz+/" * 1536
assert len(payload) == 96 * 1024
assert expected in ("red", "green")

def xd(*args):
    return subprocess.run(["xdotool", *args], check=True, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, text=True).stdout.strip()

def state(pid):
    try:
        return pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
    except FileNotFoundError:
        return "-"

def run(tag, hold_ms, close):
    out = root / tag
    out.mkdir()
    env = env0.copy()
    for key, name in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"),
                      ("XDG_RUNTIME_DIR", "runtime"), ("XDG_DATA_HOME", "data")]:
        path = out / name
        path.mkdir(mode=0o700)
        env[key] = str(path)
    cfg = out / "fixture.toml"
    cfg.write_text(f"""version = 1
default_profile = "local:exit-probe"
[hotkeys]
close-pane = [["Ctrl-Alt-W"]]
[[profiles]]
id = "local:exit-probe"
name = "Disposable local probe"
type = "local"
[profiles.options]
command = {json.dumps(sys.executable)}
args = [{json.dumps(str(here / 'probe-child.py'))}]
""")
    env.update(PURRMINAL_CONFIG=str(cfg), PURRMINAL_SIZE="1120x640", CLOSE_AUDIT_ROOT=str(out))
    with (out / "app.log").open("wb") as log:
        app = subprocess.Popen([env["AUDIT_BIN"]], env=env, stdout=log, stderr=subprocess.STDOUT)
    clip = None
    pids = []
    def wait(fn, timeout=6):
        stop = time.monotonic() + timeout
        while time.monotonic() < stop:
            try: x = fn()
            except (FileNotFoundError, subprocess.CalledProcessError): x = None
            if x:
                return x
            if app.poll() is not None:
                raise RuntimeError(f"fixture app exited: {app.returncode}")
            time.sleep(0.002)
        raise TimeoutError(f"{tag} {fn}")
    def field(name):
        return (out / name).read_text()
    def raw(role):
        return (out / f"{role}.raw").read_bytes()
    try:
        def window():
            hits = xd("search", "--pid", str(app.pid), "--onlyvisible", "--name", "Purrminal$").splitlines()
            return hits[0] if hits else None
        wid = wait(window, 10)
        xd("windowfocus", "--sync", wid)
        left_pid = int(wait(lambda: field("left.pid")))
        pids.append(left_pid)
        xd("key", "--clearmodifiers", "ctrl+shift+s")
        right_pid = int(wait(lambda: field("right.pid")))
        pids.append(right_pid)
        before = wait(lambda: ast.literal_eval(field("right.size")))
        wait(lambda: ast.literal_eval(field("left.size")) == before)
        assert field("left.veof") == "4"
        xd("mousemove", "--window", wid, "825", "120", "mousedown", "1", "mouseup", "1", "key", "--delay", "0", "r")
        wait(lambda: raw("right") == b"r")
        right_reference_ns = int(wait(lambda: field("right.recv")))
        xd("mousemove", "--window", wid, "235", "120", "mousedown", "1", "mouseup", "1", "key", "--delay", "0", "l")
        wait(lambda: raw("left") == b"l")
        kernel_count = 0
        hold_started = None
        if hold_ms:
            clip_path = out / "clipboard"
            clip_path.write_bytes(payload)
            clip_ready = out / "clipboard.ready"
            with (out / "clipboard.log").open("wb") as log:
                clip = subprocess.Popen([sys.executable, str(here / "clipboard.py"), str(clip_path), str(clip_ready)],
                                        env=env, stdout=log, stderr=subprocess.STDOUT)
            wait(clip_ready.exists)
            (out / "hold").write_text(str(hold_ms))
            hold_started = int(wait(lambda: field("left.hold")))
            xd("key", "--clearmodifiers", "ctrl+shift+v")
            kernel_count = int(wait(lambda: field("left.kernel")).split()[1])
        if not close:
            # The left write has already reached the kernel, but the test
            # child has not read any of it. Queue one left byte behind the
            # paste and immediately send a separate right-side byte.
            key_requested = time.monotonic_ns()
            xd("key", "--delay", "0", "--clearmodifiers", "m", "mousemove", "--window",
               wid, "825", "120", "mousedown", "1", "mouseup", "1", "key", "--delay", "0", "k")
            wait(lambda: raw("right") == b"rk")
            received = int(wait(lambda: field("right.recv") if int(field("right.recv")) > right_reference_ns else None))
            elapsed = (received - key_requested) / 1_000_000
            left_exact = b"l" + payload + b"m"
            wait(lambda: raw("left") == left_exact)
            release = int(wait(lambda: field("left.release")))
            assert raw("left") == left_exact and raw("right") == b"rk"
            assert not (out / "left.hup").exists()
            assert ast.literal_eval(field("left.size")) == ast.literal_eval(field("right.size")) == before
            assert state(left_pid) not in ("Z", "-") and state(right_pid) not in ("Z", "-")
            if expected == "green":
                assert received < release, (received, release)
                assert elapsed < latency_limit_ms, elapsed
            else:
                assert received >= release, (received, release)
                assert elapsed > hold_ms * .7, elapsed
            return dict(case=tag, expected=expected, right_key_ms=round(elapsed, 2),
                        left_release_after_key_ms=round((release-received)/1e6, 2),
                        kernel_pending=kernel_count, left_bytes=len(left_exact),
                        left_sha256=hashlib.sha256(left_exact).hexdigest(), right_input="rk",
                        geometry=before)
        close_requested = time.monotonic_ns()
        xd("key", "--delay", "0", "--clearmodifiers", "ctrl+alt+w", "k")
        wait(lambda: raw("right") == b"rk")
        received = int(wait(lambda: field("right.recv") if int(field("right.recv")) > right_reference_ns else None))
        hup = int(wait(lambda: field("left.hup")))
        elapsed = (received - close_requested) / 1_000_000
        assert received > right_reference_ns
        after = wait(lambda: ast.literal_eval(field("right.size")) if ast.literal_eval(field("right.size"))[0] > before[0] else None)
        assert abs(before[1] - after[1]) <= 1
        app_still_alive = app.poll() is None
        child_state = state(left_pid)
        right_exact = raw("right")
        assert right_exact == b"rk" and app_still_alive and state(right_pid) not in ("Z", "-")
        if expected == "red":
            wait(lambda: state(left_pid) in ("Z", "-"))
            child_state = state(left_pid)
            left_bytes = raw("left")
            assert left_bytes == b"l" + (payload if hold_ms else b"")
            time.sleep(.05)
            state_after_50ms = state(left_pid)
            release = int(field("left.release")) if hold_ms else None
            assert elapsed > 170, elapsed
            if hold_ms:
                assert close_requested < release <= hup <= received, (close_requested, release, hup, received)
                assert elapsed > hold_ms * .7, elapsed
            else:
                assert (received - hup) / 1_000_000 > 170
            cleanup_ms = None
            reopened = None
        else:
            # Interaction must be independent of both portable-pty's grace
            # period and the child's deliberately withheld reads.
            assert elapsed < latency_limit_ms, elapsed
            if hold_ms:
                assert received < hold_started + hold_ms * 1_000_000
            assert not hold_ms or not (out / "left.release").exists()
            wait(lambda: state(left_pid) == "-", timeout=2.5)
            cleanup_ms = round((time.monotonic_ns()-close_requested)/1e6, 2)
            left_bytes = raw("left")
            # The synthetic app requested cancellation while the slave read
            # nothing. Unsent accepted or in-flight bytes must not cross into
            # the surviving pane or a later session; no implicit retry.
            assert left_bytes == b"l"
            assert not (out / "left.release").exists()
            state_after_50ms = None
            release = None
            xd("key", "--clearmodifiers", "ctrl+shift+s")
            new_pid = int(wait(lambda: field("new.pid")))
            pids.append(new_pid)
            wait(lambda: field("new.size"))
            xd("mousemove", "--window", wid, "825", "120", "mousedown", "1", "mouseup", "1", "key", "--delay", "0", "n")
            wait(lambda: raw("new") == b"n")
            assert raw("right") == b"rk" and raw("left") == left_bytes
            reopened = raw("new").decode()
        return dict(case=tag, expected=expected, key_after_close_ms=round(elapsed, 2),
                    close_to_hup_ms=round((hup-close_requested)/1e6, 2),
                    close_to_confirmed_reap_ms=cleanup_ms,
                    close_to_left_read_release_ms=round((release-close_requested)/1e6, 2) if release else None,
                    hup_to_key_ms=round((received-hup)/1e6, 2),
                    left_bytes=len(left_bytes), left_sha256=hashlib.sha256(left_bytes).hexdigest(),
                    kernel_pending=kernel_count, right_input=right_exact.decode(),
                    reopened_input=reopened, right_before=before, right_after=after,
                    left_child_state=child_state, left_child_state_after_50ms=state_after_50ms)
    finally:
        if clip:
            clip.terminate()
            clip.wait(timeout=3)
        for pid in pids:
            proc_cwd = pathlib.Path(f"/proc/{pid}/environ")
            try:
                marker = ("CLOSE_AUDIT_ROOT=" + str(out)).encode()
                if marker in proc_cwd.read_bytes().split(b"\0"):
                    os.kill(pid, signal.SIGKILL)
            except (OSError, ProcessLookupError):
                pass
        app.terminate()
        try: app.wait(timeout=4)
        except subprocess.TimeoutExpired:
            app.kill()
            app.wait()

scenario = env0.get("PURRMINAL_PTY_SCENARIO", "all")
cases = {"normal": (1400, False), "kill-only": (0, True), "close-full": (1400, True)}
assert scenario == "all" or scenario in cases
for name in cases if scenario == "all" else [scenario]:
    print(json.dumps(run(name, *cases[name]), sort_keys=True), flush=True)
PTY_HARNESS
