#!/usr/bin/env bash
# Optional Linux local lifecycle acceptance; separate from the primary fixture.
# Usage: AUDIT_BIN=/path/to/purrminal PURRMINAL_PTY_LIFECYCLE_CASE=last-close|retained-slave|oversize script [output-dir]
# Defaults to green last-close. AUDIT_EXPECT=red is supported for last-close only.
# Run with a strictly isolated X11 display; never target a desktop X session.
set -euo pipefail
# Scripted checks never want the first-run setup overlay.
export PURRMINAL_ONBOARDING=0
umask 077
script="$(realpath "$0")"
if [[ "$#" -gt 1 ]]; then printf 'Usage: %s [output-dir]\n' "$script" >&2; exit 2; fi
if [[ "${1:-}" == "--help" ]]; then sed -n '2,5p' "$script"; exit 0; fi
root="$(dirname "$(dirname "$script")")"
export AUDIT_BIN="$(realpath "${AUDIT_BIN:-${BIN:-$root/target/debug/purrminal}}")"
[[ -x "$AUDIT_BIN" ]] || { printf 'Missing executable: %s\n' "$AUDIT_BIN" >&2; exit 2; }
export PURRMINAL_PTY_LIFECYCLE_CASE="${PURRMINAL_PTY_LIFECYCLE_CASE:-last-close}"
export AUDIT_EXPECT="${AUDIT_EXPECT:-green}"
case "$PURRMINAL_PTY_LIFECYCLE_CASE:$AUDIT_EXPECT" in
    last-close:green|last-close:red|retained-slave:green|oversize:green) ;;
    *) printf 'Expected last-close green/red, retained-slave green or oversize green\n' >&2; exit 2 ;;
esac
if [[ "${PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY:-}" != 1 ]]; then
    exec env PURRMINAL_WORKBENCH_TEST_ISOLATED_DISPLAY=1 xvfb-run -a \
        -s '-screen 0 1380x820x24 -nolisten tcp' "$script" "$@"
fi
: "${DISPLAY:?Need isolated X11 DISPLAY}"
: "${XAUTHORITY:?Need isolated X11 XAUTHORITY}"
[[ -r "$XAUTHORITY" ]]
xdpyinfo >/dev/null
command -v xdotool >/dev/null
if [[ "$PURRMINAL_PTY_LIFECYCLE_CASE" == oversize ]]; then
    command -v import >/dev/null
    command -v tesseract >/dev/null
fi
python3 -c 'import tkinter'
unset WAYLAND_DISPLAY XMODIFIERS PURRMINAL_VAULT PURRMINAL_VAULT_PASSPHRASE
out="${1:-$(mktemp -d "${TMPDIR:-/tmp}/tabby-pty-lifecycle.out.XXXXXX")}"
mkdir -p "$out"
out="$(realpath "$out")"
# Allow wrapper diagnostics in the requested directory, not reused scenario data.
out="$out/$PURRMINAL_PTY_LIFECYCLE_CASE"
mkdir "$out"
fixture="$(mktemp -d "${TMPDIR:-/tmp}/tabby-pty-lifecycle.src.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT
cat >"$fixture/probe-child.py" <<'PTY_CHILD'
"""Synthetic PTY: no commands, persistence or external targets."""
import array
import fcntl
import os
import pathlib
import select
import signal
import termios
import time
import tty

root = pathlib.Path(os.environ["PTY_LIFECYCLE_PROBE"])

def report(name, value):
    target = root / name
    temp = root / (name + ".next")
    temp.write_text(str(value))
    temp.replace(target)

def start_ticks():
    return pathlib.Path("/proc/self/stat").read_text().rsplit(")", 1)[1].split()[19]

for role in ("left", "right"):
    try:
        raw = (root / f"{role}.raw").open("xb", buffering=0)
        break
    except FileExistsError:
        pass
else:
    raise RuntimeError("unexpected third terminal")

tty.setraw(0)
attrs = termios.tcgetattr(0)
attrs[6][termios.VEOF] = b"\x04"
termios.tcsetattr(0, termios.TCSANOW, attrs)
assert termios.tcgetattr(0)[6][termios.VEOF][0] == 4
report(f"{role}.veof", "4")
signal.signal(signal.SIGHUP, lambda *_: report(f"{role}.hup", time.monotonic_ns()))

if role == "left" and os.environ["PTY_LIFECYCLE_CASE"] == "retained-slave":
    if os.fork() == 0:
        # Keep the explicit slave inherited on fd 0, but don't remain in the
        # direct child's process/session group or interact with the tty.
        os.setsid()
        signal.signal(signal.SIGHUP, signal.SIG_IGN)
        report("helper.identity", f"{os.getpid()} {start_ticks()}")
        first_inode = os.fstat(0).st_ino
        report("helper.held-inode", first_inode)
        stop = time.monotonic() + 20.0  # bounded even if the tester dies
        while time.monotonic() < stop and not (root / "helper.release").exists():
            if (root / "helper.confirm").exists() and not (root / "helper.held-after").exists():
                assert os.fstat(0).st_ino == first_inode
                report("helper.held-after", first_inode)
            time.sleep(.004)
        raw.close()
        os._exit(0)

report(f"{role}.identity", f"{os.getpid()} {start_ticks()}")
os.write(1, (role.upper() + " DISPOSABLE SLOW PTY\r\n").encode())
held = False
size = None
while True:
    next_size = tuple(os.get_terminal_size(0))
    if next_size != size:
        report(f"{role}.size", next_size)
        size = next_size
    if role == "left" and not held and (root / "hold").exists():
        started = time.monotonic_ns()
        limit = started + int((root / "hold").read_text()) * 1_000_000
        held = True
        report("left.hold", started)
        noted = False
        while time.monotonic_ns() < limit:
            count = array.array("i", [0])
            fcntl.ioctl(0, termios.FIONREAD, count, True)
            if count[0] and not noted:
                report("left.kernel", f"{time.monotonic_ns()} {count[0]}")
                noted = True
            time.sleep(.002)
        report("left.release", time.monotonic_ns())
    if select.select([0], [], [], .003)[0]:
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
cat >"$fixture/clipboard-direct.py" <<'PTY_CLIPBOARD_DIRECT'
"""Private X11 fixture clipboard, using an authenticated isolated display only."""
import ctypes as c
import pathlib
import sys

lib = c.CDLL("libX11.so.6")
Dpy, UL, Int, Bool, Void = c.c_void_p, c.c_ulong, c.c_int, c.c_int, c.c_void_p

def fn(name, args, result):
    f = getattr(lib, name)
    f.argtypes = args
    f.restype = result
    return f

class SelectionRequest(c.Structure):
    _fields_ = [("type", Int), ("serial", UL), ("send_event", Bool), ("display", Dpy),
                ("owner", UL), ("requestor", UL), ("selection", UL), ("target", UL),
                ("property", UL), ("time", UL)]

class SelectionNotify(c.Structure):
    _fields_ = [("type", Int), ("serial", UL), ("send_event", Bool), ("display", Dpy),
                ("requestor", UL), ("selection", UL), ("target", UL), ("property", UL),
                ("time", UL)]

class XEvent(c.Union):
    _fields_ = [("type", Int), ("request", SelectionRequest), ("notification", SelectionNotify),
                ("pad", c.c_long * 24)]

open_display = fn("XOpenDisplay", [c.c_char_p], Dpy)
default_root = fn("XDefaultRootWindow", [Dpy], UL)
create = fn("XCreateSimpleWindow", [Dpy, UL, Int, Int, c.c_uint, c.c_uint, c.c_uint, UL, UL], UL)
intern = fn("XInternAtom", [Dpy, c.c_char_p, Bool], UL)
set_owner = fn("XSetSelectionOwner", [Dpy, UL, UL, UL], Int)
get_owner = fn("XGetSelectionOwner", [Dpy, UL], UL)
extended_size = fn("XExtendedMaxRequestSize", [Dpy], c.c_long)
change_property = fn("XChangeProperty", [Dpy, UL, UL, UL, Int, Int, Void, Int], Int)
flush = fn("XFlush", [Dpy], Int)
send = fn("XSendEvent", [Dpy, UL, Bool, c.c_long, c.POINTER(XEvent)], Int)
next_event = fn("XNextEvent", [Dpy, c.POINTER(XEvent)], Int)

data = pathlib.Path(sys.argv[1]).read_bytes()
d = open_display(None)
if not d:
    raise RuntimeError("failed to open isolated authenticated display")
max_units = extended_size(d)
if max_units * 4 <= len(data) + 64:
    raise RuntimeError(f"X11 request cap {max_units * 4} too small for direct fixture payload")
w = create(d, default_root(d), 0, 0, 1, 1, 0, 0, 0)
clipboard = intern(d, b"CLIPBOARD", False)
targets = intern(d, b"TARGETS", False)
utf8 = intern(d, b"UTF8_STRING", False)
text = intern(d, b"TEXT", False)
string = intern(d, b"STRING", False)
atom = intern(d, b"ATOM", False)
types = (UL * 4)(targets, utf8, text, string)
buffer = c.create_string_buffer(data)
set_owner(d, clipboard, w, 0)
assert get_owner(d, clipboard) == w
pathlib.Path(sys.argv[2]).touch()
event = XEvent()
while True:
    next_event(d, c.byref(event))
    if event.type != 30: # SelectionRequest
        continue
    q = event.request
    assert q.selection == clipboard
    prop = q.property or q.target
    response = XEvent()
    if q.target == targets:
        change_property(d, q.requestor, prop, atom, 32, 0, c.cast(types, Void), len(types))
    elif q.target in (utf8, text, string):
        encoding = utf8 if q.target == text else q.target
        change_property(d, q.requestor, prop, encoding, 8, 0, c.cast(buffer, Void), len(data))
        print(f"sent complete direct selection ({len(data)} bytes)", flush=True)
    else:
        prop = 0
    response.notification = SelectionNotify(31, 0, False, d, q.requestor, q.selection, q.target, prop, q.time)
    send(d, q.requestor, False, 0, c.byref(response))
    flush(d)
PTY_CLIPBOARD_DIRECT
python3 - "$out" "$fixture" <<'PTY_HARNESS' | tee "$out/summary.jsonl"
"""Local Linux PTY lifecycle probes; all processes and clipboard data are disposable."""
import ast
import ctypes
import json
import os
import pathlib
import signal
import subprocess
import sys
import time

out = pathlib.Path(sys.argv[1])
src = pathlib.Path(sys.argv[2])
case = os.environ["PURRMINAL_PTY_LIFECYCLE_CASE"]
expected = os.environ["AUDIT_EXPECT"]
hold_ms = 1400
payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz+/" * 1536
assert len(payload) == 96 * 1024

# Own the optional helper's eventual reaping after its shell parent exits.
libc = ctypes.CDLL(None, use_errno=True)
if libc.prctl(36, 1, 0, 0, 0) != 0:  # Linux PR_SET_CHILD_SUBREAPER
    err = ctypes.get_errno()
    raise OSError(err, os.strerror(err))

def proc_fields(path):
    try:
        return path.read_text().rsplit(")", 1)[1].split()
    except (FileNotFoundError, ProcessLookupError):
        return None

def proc_status(identity):
    pid, started = identity
    f = proc_fields(pathlib.Path(f"/proc/{pid}/stat"))
    return f[0] if f and int(f[19]) == started else None

def worker_set(app_pid):
    workers = set()
    for task in pathlib.Path(f"/proc/{app_pid}/task").iterdir():
        try:
            if (task / "comm").read_text().strip() == "local-pty-io":
                f = proc_fields(task / "stat")
                if f:
                    workers.add((int(task.name), int(f[19])))
        except (FileNotFoundError, ProcessLookupError):
            pass
    return workers

def tid_alive(app_pid, identity):
    tid, started = identity
    f = proc_fields(pathlib.Path(f"/proc/{app_pid}/task/{tid}/stat"))
    return f is not None and int(f[19]) == started

def reaped(identity):
    return identity is not None and proc_status(identity) is None

def xd(*args):
    return subprocess.run(["xdotool", *args], check=True, text=True, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, timeout=3).stdout.strip()

def field(name):
    return (out / name).read_text()

def raw(role):
    return (out / f"{role}.raw").read_bytes()

def known_child(role):
    return tuple(map(int, field(f"{role}.identity").split()))

def reap_if_adopted(identity):
    if identity is None:
        return None
    try:
        return os.waitpid(identity[0], os.WNOHANG)[0]
    except ChildProcessError:
        return None

def safe_kill(identity):
    if identity is None:
        return
    pid, _ = identity
    if proc_status(identity) in (None, "Z"):
        return
    try:
        env = pathlib.Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
        marker = ("PTY_LIFECYCLE_PROBE=" + str(out)).encode()
        if marker in env and proc_status(identity) not in (None, "Z"):
            os.kill(pid, signal.SIGKILL)
    except (FileNotFoundError, ProcessLookupError, PermissionError):
        pass

env = os.environ.copy()
for key, name in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"),
                  ("XDG_RUNTIME_DIR", "runtime"), ("XDG_DATA_HOME", "data")]:
    path = out / name
    path.mkdir(mode=0o700)
    env[key] = str(path)
cfg = out / "fixture.toml"
cfg.write_text(f"""version = 1
default_profile = "local:lifecycle-probe"
[hotkeys]
close-pane = [["Ctrl-Alt-W"]]
[[profiles]]
id = "local:lifecycle-probe"
name = "Disposable lifecycle probe"
type = "local"
[profiles.options]
command = {json.dumps(sys.executable)}
args = [{json.dumps(str(src / 'probe-child.py'))}]
""")
env.update(PURRMINAL_CONFIG=str(cfg), PURRMINAL_SIZE="1120x640",
           PTY_LIFECYCLE_PROBE=str(out), PTY_LIFECYCLE_CASE=case)
with (out / "app.log").open("wb") as log:
    app = subprocess.Popen([env["AUDIT_BIN"]], env=env, stdout=log, stderr=subprocess.STDOUT)
clip = None
left = right = helper = None

def wait(fn, name, timeout=5, require_app=True):
    stop = time.monotonic() + timeout
    while time.monotonic() < stop:
        try:
            value = fn()
        except (FileNotFoundError, ProcessLookupError, subprocess.CalledProcessError):
            value = None
        if value:
            return value
        if require_app and app.poll() is not None:
            raise RuntimeError(f"fixture app exited while waiting for {name}: {app.returncode}")
        time.sleep(.002)
    raise TimeoutError(name)

try:
    w = wait(lambda: xd("search", "--pid", str(app.pid), "--onlyvisible", "--name", "Purrminal$"),
             "local app window", timeout=10).splitlines()[0]
    xd("windowfocus", "--sync", w)
    left = wait(lambda: known_child("left"), "left pid identity")
    assert field("left.veof") == "4"
    wait(lambda: field("left.size"), "left terminal readiness")
    left_worker = None
    if case == "retained-slave":
        helper = wait(lambda: known_child("helper"), "retained slave")
        retained_inode = int(wait(lambda: field("helper.held-inode"), "helper's slave inode"))
        # First pane alone: cardinality plus exact ID/start time identifies it.
        left_worker = next(iter(wait(lambda: (s if len(s := worker_set(app.pid)) == 1 else None),
                                     "one left local-pty-io worker")))
        xd("key", "--clearmodifiers", "ctrl+shift+s")
        right = wait(lambda: known_child("right"), "right pid identity")
        right_geometry = ast.literal_eval(wait(lambda: field("right.size"), "right geometry"))
        workers = wait(lambda: (s if len(s := worker_set(app.pid)) == 2 else None), "two I/O workers")
        assert left_worker in workers
        right_worker = next(iter(workers - {left_worker}))
        xd("mousemove", "--window", w, "825", "120", "mousedown", "1", "mouseup", "1",
           "key", "--delay", "0", "r")
        wait(lambda: raw("right") == b"r", "right exact marker")
        reference = int(wait(lambda: field("right.recv"), "right key timestamp"))
        xd("mousemove", "--window", w, "235", "120", "mousedown", "1", "mouseup", "1")

    xd("key", "--delay", "0", "l")
    wait(lambda: raw("left") == b"l", "left exact marker")
    def start_clipboard(data, tag):
        global clip
        if clip is not None:
            clip.terminate()
            clip.wait(timeout=3)
            clip = None
        selection = out / f"{tag}.clipboard"
        ready = out / f"{tag}.clipboard.ready"
        selection.write_bytes(data)
        sender = "clipboard-direct.py" if case == "oversize" else "clipboard.py"
        with (out / f"{tag}.clipboard.log").open("wb") as log:
            clip = subprocess.Popen([sys.executable, str(src / sender), str(selection),
                                     str(ready)], env=env, stdout=log, stderr=subprocess.STDOUT)
        wait(ready.exists, "synthetic clipboard")

    if case == "oversize":
        # Only the locally echoed marker and the payload at exactly the
        # integer cap may enter the PTY. Require visual refusal separately.
        cap = 1024 * 1024
        pattern = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz+/"
        exact = pattern * (cap // len(pattern))
        assert len(exact) == cap
        start_clipboard(exact, "exact-limit")
        xd("key", "--clearmodifiers", "ctrl+shift+v")
        before = b"l" + exact
        wait(lambda: raw("left") == before, "exactly-one-MiB clipboard accepted", timeout=7)
        start_clipboard(exact + b"!", "limit-plus-one")
        xd("key", "--clearmodifiers", "ctrl+shift+v")

        def banner():
            target = out / "refusal-banner.png"
            subprocess.run(["import", "-window", w, "-crop", "650x140+455+10", str(target)],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3, check=True)
            text = subprocess.run(["tesseract", str(target), "stdout", "--psm", "6"], text=True,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=3, check=True).stdout
            (out / "refusal-banner.ocr").write_text(text)
            return "paste too large" in " ".join(text.casefold().split())

        wait(banner, "visible Paste too large warning", timeout=5)
        assert raw("left") == before, "oversize paste leaked bytes before warning"
        # No swallow, no old oversized input that later appears after idle,
        # and no banner focus transfer. Keep the positive marker exact.
        xd("key", "--delay", "0", "n")
        wait(lambda: raw("left") == before + b"n", "subsequent ordinary input still works")
        time.sleep(.2)
        assert raw("left") == before + b"n"
        subprocess.run(["import", "-window", w, str(out / "refusal-window.png")],
                       timeout=3, check=True)
        print(json.dumps(dict(case=case, expected=expected, exact_limit_bytes=cap,
                              rejected_bytes=cap+1, leaked_bytes=0, subsequent_marker="n",
                              banner="Paste too large"), sort_keys=True), flush=True)
    else:
        start_clipboard(payload, "backpressure")
        (out / "hold").write_text(str(hold_ms))
        hold_start = int(wait(lambda: field("left.hold"), "hold started"))
        xd("key", "--clearmodifiers", "ctrl+shift+v")
        pending = int(wait(lambda: field("left.kernel"), "confirmed pending bytes").split()[1])
        requested = time.monotonic_ns()

    if case == "last-close":
        xd("key", "--delay", "0", "--clearmodifiers", "ctrl+alt+w")
        rc = app.wait(timeout=7)
        elapsed_ms = (time.monotonic_ns() - requested) / 1e6
        state_at_exit = proc_status(left)
        hup = int(wait(lambda: field("left.hup"), "final pane HUP", require_app=False))
        print(json.dumps(dict(case=case, expected=expected, app_status=rc, app_exit_ms=round(elapsed_ms, 2),
                              pending=pending, hup_ms=round((hup-requested)/1e6, 2),
                              child_state_at_app_exit=state_at_exit, left_bytes=len(raw("left")),
                              left_read_released=(out / "left.release").exists()), sort_keys=True), flush=True)
        assert rc == 0, rc
        if expected == "green":
            # Inspect before doing any adopted-child cleanup in finally.
            assert state_at_exit is None, f"direct child not reaped: {state_at_exit}"
            assert elapsed_ms < 1200, elapsed_ms
            assert raw("left") == b"l"
            assert not (out / "left.release").exists()
        else:
            assert elapsed_ms > 900 and raw("left") == b"l" + payload
            assert state_at_exit == "Z", f"unexpected legacy reaper behavior: {state_at_exit}"

    elif case == "retained-slave":
        xd("key", "--delay", "0", "--clearmodifiers", "ctrl+alt+w", "k")
        wait(lambda: raw("right") == b"rk", "right exact surviving marker")
        received = int(wait(lambda: field("right.recv") if int(field("right.recv")) > reference else None,
                            "right marker timestamp"))
        elapsed_ms = (received - requested)/1e6
        assert elapsed_ms < 150 and received < hold_start + hold_ms*1_000_000, elapsed_ms
        wait(lambda: reaped(left), "direct child reaped", timeout=2.5)
        reap_ms = (time.monotonic_ns() - requested)/1e6
        wait(lambda: not tid_alive(app.pid, left_worker), "original exact I/O worker ended", timeout=1)
        io_ms = (time.monotonic_ns() - requested)/1e6
        assert tid_alive(app.pid, right_worker), "survivor I/O worker ended"
        assert proc_status(helper) not in (None, "Z"), "retained-slave helper failed to remain alive"
        # Helper fstats its own inherited slave only after both independent
        # app-source checkpoints. Parent process exit is not an EOF proof.
        (out / "helper.confirm").touch(exist_ok=False)
        assert int(wait(lambda: field("helper.held-after"), "helper fd still open")) == retained_inode
        assert raw("left") == b"l" and raw("right") == b"rk"
        assert not (out / "left.release").exists()
        expanded = wait(lambda: ast.literal_eval(field("right.size"))
                        if ast.literal_eval(field("right.size"))[0] > right_geometry[0] else None,
                        "right geometry reflow")
        print(json.dumps(dict(case=case, expected=expected, right_key_ms=round(elapsed_ms, 2),
                              direct_child_confirmed_absent_ms=round(reap_ms, 2),
                              exact_io_worker_confirmed_absent_ms=round(io_ms, 2),
                              still_held_slave_inode=retained_inode, pending=pending, left_bytes=1,
                              right_bytes="rk", right_before=right_geometry, right_after=expanded),
                         sort_keys=True), flush=True)
finally:
    if clip is not None:
        clip.terminate()
        try:
            clip.wait(timeout=3)
        except subprocess.TimeoutExpired:
            clip.kill()
            clip.wait()

    # Safe scoped recovery for both passes and failures. Identity consists of
    # PID/starttime, and signals are only sent with the exact fixture marker.
    def recover_known(identity, role):
        if identity is not None:
            return identity
        try:
            return known_child(role)
        except (FileNotFoundError, ValueError):
            return None

    left = recover_known(left, "left")
    right = recover_known(right, "right")
    helper = recover_known(helper, "helper")
    (out / "helper.release").touch()
    app.terminate()
    try:
        app.wait(timeout=3)
    except subprocess.TimeoutExpired:
        app.kill()
        app.wait()

    identities = [i for i in [left, right, helper] if i is not None]
    deadline = time.monotonic() + .25
    while time.monotonic() < deadline and any(proc_status(i) is not None for i in identities):
        for identity in identities:
            reap_if_adopted(identity)
        time.sleep(.004)
    for identity in identities:
        safe_kill(identity)
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline and any(proc_status(i) is not None for i in identities):
        for identity in identities:
            reap_if_adopted(identity)
        time.sleep(.004)
    leftovers = [i[0] for i in identities if proc_status(i) is not None]
    assert not leftovers, f"fixture cleanup left known pids: {leftovers}"
PTY_HARNESS
