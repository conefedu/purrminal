#!/usr/bin/env python3
"""Check actual per-pane byte snapshots; --self-test uses synthetic snapshots only."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys

PHASES = (
    "raw-left", "left-preedit", "left-commit", "cancel-preedit", "cancel",
    "mouse-preedit", "mouse-focus", "mouse-space", "right-preedit", "right-commit",
    "keyboard-preedit", "keyboard-focus", "keyboard-space", "left-fresh-preedit",
    "left-fresh-commit", "raw-restored",
)
HELLO = "你好".encode()
CHINA = "中国".encode()
# Already calibrated by the first real left-pane conversion.
PENDING = HELLO


def require(ok, why):
    if not ok:
        raise ValueError(why)


def evidence(rows, mode):
    require(mode in ("stock", "patched"), "unknown build class")
    require([r.get("phase") for r in rows] == list(PHASES), "missing, duplicate, or out-of-order phase")
    ids = None
    readings = []
    for row in rows:
        require(set(row) == {"phase", "panes"} and len(row["panes"]) == 2, "invalid receipt shape")
        pair, data = [], []
        for pane in row["panes"]:
            require(set(pane) == {"pid", "tty", "hex"}, "invalid pane shape")
            pid, tty, hx = pane["pid"], pane["tty"], pane["hex"]
            require(type(pid) == int and pid > 1 and re.fullmatch(r"/dev/pts/[0-9]+", tty), "invalid PTY identity")
            require(isinstance(hx, str) and re.fullmatch(r"(?:[0-9a-f]{2}){0,64}", hx), "invalid bytes")
            pair.append((pid, tty))
            data.append(bytes.fromhex(hx))
        require(pair[0][0] != pair[1][0] and pair[0][1] != pair[1][1], "receipts need two distinct PTYs/processes")
        if ids is None:
            ids = pair
        require(pair == ids, "pane identity changed")
        readings.append(tuple(data))

    left, right = b"", b""
    focus = []
    for phase, actual in zip(PHASES, readings):
        if phase == "raw-left":
            left += b"z"
        elif phase in ("left-commit", "left-fresh-commit"):
            left += HELLO
        elif phase == "right-commit":
            right += CHINA
        elif phase == "raw-restored":
            left += b"y"
        elif phase in ("mouse-space", "keyboard-space"):
            side = 1 if phase == "mouse-space" else 0
            previous = right if side == 1 else left
            if actual[side] == previous + b" ":
                delta, result = b" ", "reset"
            elif actual[side] == previous + PENDING:
                delta, result = PENDING, "cross-pane-commit"
            else:
                raise ValueError(f"{phase}: unclassified PTY result: {actual[0].hex()}/{actual[1].hex()}")
            if side == 1:
                right += delta
            else:
                left += delta
            focus.append(result)
        require(actual == (left, right),
                f"{phase}: expected {left.hex()}/{right.hex()}, got {actual[0].hex()}/{actual[1].hex()}")
    return tuple(focus)


def parent_of(pid):
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("PPid:"):
            return int(line.split()[1])
    raise ValueError("cannot verify process parent")


def snapshot(root, phase, app):
    require(phase in PHASES and app > 1, "invalid capture arguments")
    panes = []
    for name in ("left", "right"):
        pid = int((root / f"{name}.pid").read_text())
        ancestor = pid
        for _ in range(8):
            require(ancestor > 1, "recorder is not an application descendant")
            ancestor = parent_of(ancestor)
            if ancestor == app:
                break
        require(ancestor == app, "cannot attribute recorder to application")
        tty = os.readlink(f"/proc/{pid}/fd/0")
        require(re.fullmatch(r"/dev/pts/[0-9]+", tty), "recorder has no native PTY")
        with (root / name).open("rb") as f:
            data = f.read(65)
        require(len(data) <= 64, "unexpected PTY output volume")
        panes.append({"pid": pid, "tty": tty, "hex": data.hex()})
    return {"phase": phase, "panes": panes}


def synthetic(mouse, keyboard):
    # Explicit independent phase snapshots, not the state transition checker above.
    l, r = b"z" + HELLO, mouse + CHINA
    values = [(b"z", b"")] * 2 + [(l, b"")] * 5 + [(l, mouse)] * 2 + [
        (l, r), (l, r), (l, r), (l + keyboard, r), (l + keyboard, r),
        (l + keyboard + HELLO, r), (l + keyboard + HELLO + b"y", r),
    ]
    return [{"phase": p, "panes": [{"pid": 71 + i, "tty": f"/dev/pts/{i}",
            "hex": b.hex()} for i, b in enumerate(v)]} for p, v in zip(PHASES, values)]


def test_real_capture():
    # Independent POSIX PTYs, without a display, IME, or Purrminal. Validate
    # the receipt's process ancestry and tty attribution, not IME behavior.
    import pty
    import select
    import subprocess
    import tempfile

    child = """import os, pathlib, sys, time, tty
root, pane = pathlib.Path(sys.argv[1]), sys.argv[2]
tty.setraw(0)
(root / (pane + '.pid')).write_text(str(os.getpid()))
print('ready', flush=True)
(root / pane).write_bytes(os.read(0, 1))
print('read', flush=True)
time.sleep(30)
"""

    def line(proc, wanted):
        require(select.select([proc.stdout], [], [], 5)[0] and proc.stdout.readline() == wanted,
                "PTY fixture child did not report " + repr(wanted))

    with tempfile.TemporaryDirectory() as name:
        root, processes, masters = Path(name), [], []
        try:
            for i, pane in enumerate(("left", "right")):
                master, slave = pty.openpty()
                masters.append(master)
                try:
                    proc = subprocess.Popen([sys.executable, "-IB", "-c", child, name, pane],
                                            stdin=slave, stdout=subprocess.PIPE)
                    processes.append(proc)
                finally:
                    os.close(slave)
                line(proc, b"ready\n")
                os.write(master, bytes([ord("a") + i]))
                line(proc, b"read\n")
            panes = snapshot(root, "raw-left", os.getpid())["panes"]
            require([p["hex"] for p in panes] == ["61", "62"] and panes[0]["tty"] != panes[1]["tty"],
                    "capture did not preserve distinct real PTY inputs")
            try:
                snapshot(root, "raw-left", processes[0].pid)
            except ValueError:
                pass
            else:
                raise AssertionError("accepted a recorder not descended from the declared application")
        finally:
            for proc in processes:
                proc.terminate()
                proc.wait(timeout=5)
                proc.stdout.close()
            for master in masters:
                os.close(master)


def test_no_ambient_display():
    # No X server or actual input tools are called by these launcher fixtures.
    import shlex
    import subprocess
    import tempfile
    with tempfile.TemporaryDirectory() as name:
        root = Path(name)
        shim, call = root / "bin", root / "input-called"
        shim.mkdir()
        for tool in ("xdotool", "xprop", "import", "Xvfb", "xauth", "fcitx5"):
            path = shim / tool
            path.write_text("#!/bin/sh\necho called >> " + shlex.quote(str(call)) + "\nexit 91\n")
            path.chmod(0o700)
        wrapper = shim / "xvfb-run"
        wrapper.write_text("#!/bin/sh\n[ -z \"${DISPLAY:-}${XAUTHORITY:-}${WAYLAND_DISPLAY:-}\" ] || exit 90\nexit 42\n")
        wrapper.chmod(0o700)
        env = {**os.environ, "DISPLAY": ":77", "WAYLAND_DISPLAY": "ambient",
               "XAUTHORITY": "/dev/null", "BIN": "/bin/true",
               "PURRMINAL_PINYIN_TEST_ISOLATED_DISPLAY": "1",
               "PATH": str(shim) + os.pathsep + os.environ["PATH"]}
        driver = Path(__file__).with_name("check-linux-pinyin.sh")
        for num, status in enumerate((42, 1)):
            outcome = subprocess.run([str(driver), str(root / str(num))], env=env,
                                     capture_output=True, timeout=8)
            require(outcome.returncode == status and not call.exists(),
                    f"outer display isolation failed: {outcome.returncode}")
            # Simulate a bad launcher returning an unowned display and authority;
            # the inner guard must reject before xprop or any input command.
            wrapper.write_text('#!/bin/sh\nwhile [ "$1" != bash ]; do shift; done\n'
                               'DISPLAY=:77 XAUTHORITY=/dev/null exec "$@"\n')

def tests():
    import copy
    base = synthetic(b" ", b" ")
    require(evidence(base, "patched") == ("reset", "reset"), "fixture safe")
    for m in (b" ", PENDING):
        for k in (b" ", PENDING):
            want = tuple("reset" if x == b" " else "cross-pane-commit" for x in (m, k))
            for mode in ("stock", "patched"):
                require(evidence(synthetic(m, k), mode) == want, "fixture classification")
    bad = [base[1:], base + base[-1:], [base[1], base[0]] + base[2:]]
    for at, side, field, value in [
        (0, 0, "hex", ""), (1, 1, "hex", PENDING.hex()), (2, 0, "hex", HELLO.hex()),
        (4, 0, "hex", (b"z" + HELLO + b"\x1b").hex()),
        (7, 0, "hex", (b"z" + HELLO + PENDING).hex()), (7, 1, "hex", CHINA.hex()),
        (9, 1, "hex", (b" " + CHINA * 2).hex()), (12, 1, "hex", b" ".hex()),
        (15, 0, "hex", "abcd"), (6, 1, "pid", 71), (6, 1, "tty", "/dev/pts/0"),
        (3, 0, "pid", 3101), (8, 0, "tty", "/dev/null"),
    ]:
        v = copy.deepcopy(base)
        v[at]["panes"][side][field] = value
        bad.append(v)
    for v in bad:
        try:
            evidence(v, "stock")
        except ValueError:
            continue
        raise AssertionError("invalid synthetic fixture accepted")
    test_real_capture()
    test_no_ambient_display()
    print("OK independent POSIX PTY capture and ambient-display rejection (not native IME)")
    print(f"OK synthetic receipt checks: 4 focus combinations; {len(bad)} invalid traces rejected (not native IME)")


def main(argv):
    if argv == ["--self-test"]:
        tests()
        return 0
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="command", required=True)
    snap = sub.add_parser("capture")
    snap.add_argument("root", type=Path)
    snap.add_argument("phase", choices=PHASES)
    snap.add_argument("app", type=int)
    verify = sub.add_parser("verify")
    verify.add_argument("trace", type=Path)
    verify.add_argument("mode", choices=("stock", "patched"))
    verify.add_argument("executable", type=Path)
    args = p.parse_args(argv)
    if args.command == "capture":
        print(json.dumps(snapshot(args.root, args.phase, args.app), separators=(",", ":")))
        return 0
    require(args.trace.stat().st_size < 32768, "trace too large")
    rows = [json.loads(line) for line in args.trace.read_text().splitlines()]
    mouse, keyboard = evidence(rows, args.mode)
    with args.executable.open("rb") as f:
        h = hashlib.sha256()
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
        digest = h.hexdigest()
    for row in rows:
        print(f"PTY_BYTES {args.mode} {row['phase']}: "
              + " ".join(f"{pane['pid']}@{pane['tty']}={pane['hex'] or '-'}" for pane in row["panes"]))
    complete = (mouse, keyboard) == ("reset", "reset")
    print(f"X11_PINYIN {args.mode} sha256={digest} phases={len(PHASES)} "
          f"mouse={mouse} keyboard={keyboard} result={'pass' if complete else 'focus-failure'}")
    # 3 is a fully characterized cross-pane commit; never a green focus result.
    return 0 if complete else 3


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (ValueError, TypeError, OSError, KeyError) as exc:
        sys.exit(f"Pinyin receipt rejected: {exc}")
