#!/usr/bin/env python3
"""Bounded native window check for the disposable Windows x64 preview builder.

After the staged candidate ZIP passes on that same runner:
  python -I tools/windows-window-probe.py --candidate-sha256 <trusted candidate ZIP digest>

No downloads, caller-selected images, global input, foreground requests from the probe,
screenshots, or titles of unrelated windows. Launching the application itself may activate it. A failure or absent display is not a skip. A real pass
would prove only a programmatically resized GPUI window, propagation to its local
terminal child, and a clean close. A layout that never leaves the provisional 80x24
size cannot be distinguished from startup and deliberately receives no receipt. Client sizes
are Win32 units, not proof of physical pixels. This is not a keyboard, IME or installer test.
"""
import argparse
import ctypes
from ctypes import wintypes as w
import importlib.util
import os
from pathlib import Path
import platform
import re
import secrets
import stat
import subprocess
import sys
import tempfile
import time

spec = importlib.util.spec_from_file_location("lifecycle", Path(__file__).with_name("windows-preview-lifecycle.py"))
lifecycle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(lifecycle)
BOOT_GRID = (80, 24)  # Fixed provisional size in TerminalView::spawn_session.
LIMIT = 65536
LINE = re.compile(rb"([1-9]\d{0,3}) ([1-3]) ([1-9]\d{0,9}) ([1-9]\d{0,9}) ([1-9]\d{0,4}) ([1-9]\d{0,4})")


class Failure(Exception):
    pass


def require(ok, message):
    if not ok:
        raise Failure(message)


def terminal_child(root):
    """Only the fixed local --exec child writes the sequenced readings; no expected sizes supplied."""
    token = os.environ.get("PURRMINAL_QA_GRID", "")
    require(re.fullmatch(r"[a-f0-9]{32}", token) and root.is_absolute()
            and root.resolve(strict=True) == root and root.name.startswith("purrminal-win-window-"),
            "not a private window-probe child")
    live = root / "live"
    require(lifecycle.ordinary(live, stat.S_ISREG), "missing private window-probe marker")
    with live.open("rb") as f:
        require(f.read(33) == token.encode("ascii"), "incorrect private marker")
    parent, pid = os.getppid(), os.getpid()
    with (root / "samples").open("xb", buffering=0) as stream:
        end = time.monotonic() + 75
        seq = 0
        while live.exists() and time.monotonic() < end:
            stage = 3 if (root / "restore").exists() else 2 if (root / "shrink").exists() else 1
            cols, rows = os.get_terminal_size(sys.stdout.fileno())
            seq += 1
            stream.write(f"{seq} {stage} {parent} {pid} {cols} {rows}\n".encode("ascii"))
            time.sleep(0.1)


def read_samples(root, expected_parent):
    path = root / "samples"
    try:
        require(lifecycle.ordinary(path, stat.S_ISREG), "unexpected terminal reading file")
        with path.open("rb") as f:
            raw = f.read(LIMIT + 1)
    except FileNotFoundError:
        return []
    require(len(raw) <= LIMIT, "oversized terminal readings")
    # The writer may be halfway through the last line. Validate every complete line,
    # not merely the last convenient-looking record.
    records = []
    last_stage = 1
    child = None
    for number, line in enumerate(raw.split(b"\n")[:-1], 1):
        m = LINE.fullmatch(line)
        require(m is not None, "invalid terminal reading")
        seq, stage, parent, pid, cols, rows = map(int, m.groups())
        require(seq == number and last_stage <= stage <= last_stage + 1
                and (number != 1 or stage == 1) and parent == expected_parent
                and pid != parent and (child is None or pid == child), "inconsistent terminal readings")
        records.append((seq, pid, stage, (cols, rows)))
        child, last_stage = pid, stage
    return records


def eligible(pid, expected_pid, root, unowned, shown, cls, title):
    return (pid == expected_pid and root and unowned and shown and cls == "Zed::Window"
            and (title == "Purrminal" or title.endswith(" — Purrminal")))


class Win32:
    def __init__(self, pid):
        self.pid = pid
        self.callback = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
        user32 = ctypes.WinDLL("user32", use_last_error=True)

        def api(name, args, result):
            f = getattr(user32, name)
            f.argtypes, f.restype = args, result
            return f

        self.enum = api("EnumWindows", [self.callback, w.LPARAM], w.BOOL)
        self.getpid = api("GetWindowThreadProcessId", [w.HWND, ctypes.POINTER(w.DWORD)], w.DWORD)
        self.ancestor = api("GetAncestor", [w.HWND, w.UINT], w.HWND)
        self.owner = api("GetWindow", [w.HWND, w.UINT], w.HWND)
        self.shown = api("IsWindowVisible", [w.HWND], w.BOOL)
        text_args = [w.HWND, w.LPWSTR, ctypes.c_int]
        self.classname = api("GetClassNameW", text_args, ctypes.c_int)
        self.title = api("GetWindowTextW", text_args, ctypes.c_int)
        rect_args = [w.HWND, ctypes.POINTER(w.RECT)]
        self.outer = api("GetWindowRect", rect_args, w.BOOL)
        self.client = api("GetClientRect", rect_args, w.BOOL)
        self.setpos = api("SetWindowPos", [w.HWND, w.HWND, ctypes.c_int, ctypes.c_int,
                                           ctypes.c_int, ctypes.c_int, w.UINT], w.BOOL)
        self.post = api("PostMessageW", [w.HWND, w.UINT, w.WPARAM, w.LPARAM], w.BOOL)

    def owned(self, hwnd):
        pid = w.DWORD()
        if not self.getpid(hwnd, ctypes.byref(pid)) or pid.value != self.pid:
            return False  # Never read title, class or other properties of unrelated windows.
        cls, title = ctypes.create_unicode_buffer(96), ctypes.create_unicode_buffer(512)
        self.classname(hwnd, cls, len(cls))
        self.title(hwnd, title, len(title))
        return eligible(pid.value, self.pid, self.ancestor(hwnd, 2) == hwnd, not self.owner(hwnd, 4),
                        self.shown(hwnd), cls.value, title.value)

    def window(self):
        found, errors = [], []
        @self.callback
        def visit(hwnd, _):
            try:
                if self.owned(hwnd):
                    found.append(hwnd)
                return True
            except Exception:
                errors.append(True)  # ctypes normally swallows callback exceptions.
                return False
        require(self.enum(visit, 0) and not errors, "cannot inspect this desktop")
        require(len(found) < 2, "ambiguous target window")
        return found[0] if found else None

    def size(self, hwnd, getter):
        rect = w.RECT()
        require(self.owned(hwnd) and getter(hwnd, ctypes.byref(rect)), "lost target window")
        return rect.right - rect.left, rect.bottom - rect.top

    def sizes(self, hwnd):
        return self.size(hwnd, self.outer), self.size(hwnd, self.client)

    def resize(self, hwnd, size):
        # SWP_NOMOVE | NOZORDER | NOACTIVATE | NOOWNERZORDER | ASYNCWINDOWPOS
        require(self.owned(hwnd) and self.setpos(hwnd, None, 0, 0, *size, 0x4216), "resize refused")

    def close(self, hwnd):
        require(self.owned(hwnd) and self.post(hwnd, 0x0010, 0, 0), "close refused")


def wait(proc, name, read, *, clock=time.monotonic, sleep=time.sleep):
    end = clock() + 12
    while clock() < end:
        require(proc.poll() is None, "application exited before " + name)
        value = read()
        if value:
            return value
        sleep(0.1)
    raise Failure("not observed: " + name)


def smaller(a, b):
    return all(0 < x < y for x, y in zip(a, b))


def exercise(proc, api, root, *, until=wait, samples=read_samples):
    hwnd = until(proc, "owned top-level GPUI window", api.window)

    seen_pid, high_water = None, 0

    def stable(stage, accept):
        previous, first = None, 0
        def observe():
            nonlocal previous, first, seen_pid, high_water
            records = samples(root, proc.pid)
            if not records:
                require(high_water == 0, "terminal readings disappeared")
                return None
            seq, pid, phase, grid = records[-1]
            require(seq >= high_water and (seen_pid is None or pid == seen_pid), "terminal child changed")
            seen_pid, high_water = pid, seq
            if phase != stage:
                return None
            outer, client = api.sizes(hwnd)
            key = (outer, client, grid)
            if key != previous or not accept(*key):
                previous, first = key, seq
                return None
            # Require four NEW independent kernel measurements since first observing
            # this HWND+grid pair, not four reads of one stale/partial line.
            if seq - first >= 4 and all(r[2:] == (stage, grid) for r in records[first-1:]):
                return key
            if any(r[2:] != (stage, grid) for r in records[first-1:]):
                first = seq
            return None
        return until(proc, f"stable stage {stage} client and child geometry", observe)

    outer, client, grid = stable(1, lambda o, c, g: o[0] > 480 and o[1] > 360
                                 and min(c) > 0 and g != BOOT_GRID)
    # Allow no mutation until the intended window/process and non-bootstrap
    # terminal geometry are both confirmed. There is no focus or Z-order request.
    require(proc.poll() is None and api.window() == hwnd, "target lost before shrinking")
    api.resize(hwnd, (outer[0] - 192, outer[1] - 112))
    (root / "shrink").touch(exist_ok=False)
    _, small_client, small_grid = stable(2, lambda o, c, g: smaller(o, outer) and smaller(c, client) and smaller(g, grid))
    require(proc.poll() is None and api.window() == hwnd, "target lost before restoring")
    api.resize(hwnd, outer)
    (root / "restore").touch(exist_ok=False)
    _, restored_client, restored_grid = stable(3, lambda o, c, g: (o, c, g) == (outer, client, grid))
    require(proc.poll() is None and api.window() == hwnd, "target lost before close")
    api.close(hwnd)
    require(proc.wait(timeout=10) == 0, "target did not exit successfully on WM_CLOSE")
    return (client, small_client, restored_client), (grid, small_grid, restored_grid)


def receipt(pin, observations):
    """Print only reviewable dimensions/source, never titles, PID, file paths or environment."""
    require(re.fullmatch("[0-9a-f]{40}", pin), "invalid observation source")
    client, grid = observations
    def sizes(triple):
        require(len(triple) == 3 and all(len(pair) == 2 and
                all(type(n) is int and 0 < n < 65536 for n in pair) for pair in triple)
                and smaller(triple[1], triple[0]) and triple[2] == triple[0], "incomplete geometry receipt")
        return ">".join(f"{width}x{height}" for width, height in triple)
    require(grid[0] != BOOT_GRID, "provisional terminal size does not qualify")
    return f"PURRMINAL_WINDOW_OK sha={pin} client={sizes(client)} child_cells={sizes(grid)} close=0"


def trial(image, root, system_root):
    token = secrets.token_hex(16)
    (root / "live").write_bytes(token.encode("ascii"))
    system = system_root / "System32"
    env = {k: str(root) for k in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP")}
    env.update(SystemRoot=str(system_root), WINDIR=str(system_root), ComSpec=str(system / "cmd.exe"),
               PATH=f"{system};{system_root}", PURRMINAL_NO_RESTORE="1", PURRMINAL_SIZE="900x620",
               PURRMINAL_CONFIG=str(root / "config.toml"), PURRMINAL_VAULT=str(root / "vault"),
               PURRMINAL_SESSION=str(root / "session.toml"), PURRMINAL_RECENT=str(root / "recent.tsv"),
               PURRMINAL_QA_GRID=token)
    args = [str(image), "--exec", sys.executable, "-IB", "-S", str(Path(__file__).resolve()),
            "--terminal-child", str(root)]
    proc = subprocess.Popen(args, cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)
    try:
        return exercise(proc, Win32(proc.pid), root)
    finally:
        try:
            (root / "live").unlink(missing_ok=True)
        finally:
            if proc.poll() is None:
                proc.kill()  # Only this failed trial's original Popen; never grants a close receipt.
                proc.wait(timeout=5)
        # On Windows the embedded child may briefly retain the open transcript
        # after the parent exits. Do not let a real cleanup failure become a pass.
        end = time.monotonic() + 4
        while (root / "samples").exists():
            try:
                (root / "samples").rename(root / "finished-samples")
                break
            except PermissionError:
                if time.monotonic() >= end:
                    raise Failure("terminal child did not release private readings")
                time.sleep(0.1)


def hosted(e):
    return (sys.platform == "win32" and sys.maxsize > 2**32 and platform.machine().upper() in ("AMD64", "X86_64")
            and e.get("GITHUB_ACTIONS") == "true" and e.get("RUNNER_OS") == "Windows" and e.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and e.get("GITHUB_REPOSITORY") == "conefedu/purrminal" and e.get("GITHUB_EVENT_NAME") == "push"
            and e.get("GITHUB_REF") == "refs/heads/dot/named-split-readiness" and e.get("GITHUB_JOB") == "native"
            and e.get("GITHUB_WORKFLOW_REF") == "conefedu/purrminal/.github/workflows/windows-preview-pilot.yml@refs/heads/dot/named-split-readiness"
            and re.fullmatch("[0-9a-f]{40}", e.get("GITHUB_SHA", "")) is not None
            and e.get("GITHUB_WORKFLOW_SHA") == e["GITHUB_SHA"])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    choice = p.add_mutually_exclusive_group(required=True)
    choice.add_argument("--candidate-sha256", help="trusted ZIP digest from this runner's candidate build")
    choice.add_argument("--terminal-child", type=Path, help=argparse.SUPPRESS)
    args = p.parse_args()
    if args.terminal_child:
        terminal_child(args.terminal_child)
        return
    require(hosted(os.environ), "requires this repository's disposable Windows x64 pilot")
    pin, digest = os.environ.get("GITHUB_SHA", ""), args.candidate_sha256.lower()
    require(re.fullmatch(r"[0-9a-f]{40}", pin) and re.fullmatch(r"[0-9a-f]{64}", digest), "invalid builder pin")
    require(lifecycle.preview.git("rev-parse", "HEAD").decode().strip() == pin, "checkout does not match candidate")
    temp = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
    archive = lifecycle.build_zip(temp / "purrminal-preview", pin)
    require(archive.resolve(strict=True) == archive, "unexpected candidate archive path")
    with tempfile.TemporaryDirectory(dir=temp, prefix="purrminal-win-window-") as scratch:
        root = Path(scratch)
        staged, _ = lifecycle.stage(root / "verified", pin, archive, digest)
        result = trial(staged / lifecycle.EXE, root, Path(os.environ["SystemRoot"]).resolve(strict=True))
    print(receipt(pin, result))  # Only after clean process exit AND private scratch removal.


if __name__ == "__main__":
    try:
        main()
    except (Failure, KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        print(str(error) if isinstance(error, Failure) else "Window probe failed: " + type(error).__name__,
              file=sys.stderr)
        sys.exit(1)
