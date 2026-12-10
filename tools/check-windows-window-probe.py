#!/usr/bin/env python3
"""Portable negative/positive fixtures. No Win32 call, GUI launch, or download."""
import ctypes
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

sys.dont_write_bytecode = True
name = "purrminal_window_probe"
if name not in sys.modules:
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name("windows-window-probe.py"))
    probe = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(probe)
else:
    probe = sys.modules[name]


class Scenario:
    proc_pid, pid, handle = 54, 73, 177
    outer, client, grid = (900, 620), (880, 580), (100, 34)
    small_outer, small_client, small_grid = (708, 508), (688, 468), (76, 27)

    def __init__(self, mode="good"):
        self.mode, self.phase, self.row, self.logs = mode, 1, 0, []
        self.moves, self.closed = [], False
        self.proc = mock.Mock(pid=self.proc_pid)
        self.proc.poll.side_effect = lambda: 12 if mode == "early exit" else None
        if mode == "close timeout":
            self.proc.wait.side_effect = subprocess.TimeoutExpired("fixture", 10)
        else:
            self.proc.wait.return_value = int(mode == "bad close code")

    def __truediv__(self, name):
        def touch(*, exist_ok):
            if exist_ok or (self.phase, name) not in ((1, "shrink"), (2, "restore")):
                raise AssertionError("unexpected stage file")
            self.phase += 1
        return mock.Mock(touch=touch)

    def window(self):
        if self.mode == "missing" or self.mode == "replaced" and self.phase == 2:
            return None
        return self.handle

    def sizes(self, handle):
        assert handle == self.handle
        if self.phase == 2:
            if self.mode == "no client resize":
                return self.small_outer, self.client
            return self.small_outer, self.small_client
        if self.phase == 3 and self.mode == "no client restore":
            return self.outer, self.small_client
        return self.outer, self.client

    def samples(self, _, parent):
        assert parent == self.proc.pid
        self.row += 1
        phase = self.phase
        grid = self.grid if phase != 2 else self.small_grid
        if phase == 1 and (self.row <= 10 or self.mode == "only bootstrap"):
            grid = probe.BOOT_GRID
        if self.mode == "stale" and self.row > 11:
            return self.logs
        if self.mode == "grid fixed" and phase == 2:
            grid = self.grid
        if self.mode == "no grid restore" and phase == 3:
            grid = self.small_grid
        if self.mode == "reuse old stage" and phase == 2:
            phase = 1
        if self.mode == "oscillating" and phase == 1 and self.row % 4 == 0:
            grid = (105, 35)
        if self.mode == "truncate" and phase == 2:
            return self.logs[:1]
        pid = self.pid + int(self.mode == "other child" and phase == 2)
        self.logs.append((self.row, pid, phase, grid))
        return self.logs

    def resize(self, handle, dims):
        assert handle == self.handle
        self.moves.append((self.phase, self.row, dims))

    def close(self, handle):
        assert handle == self.handle
        self.closed = True

    def until(self, proc, title, observe):
        # Real wait logic, only the timer is virtual.
        tick = [0.]
        def sleep(seconds):
            tick[0] += seconds
        return probe.wait(proc, title, observe, clock=lambda: tick[0], sleep=sleep)

    def run(self):
        return probe.exercise(self.proc, self, self, until=self.until, samples=self.samples)


class WindowsWindowProbe(unittest.TestCase):
    def test_stable_nonbootstrap_then_same_child_restore_and_graceful_close(self):
        sim = Scenario()
        observed = sim.run()
        pin = "8" * 40
        self.assertEqual(probe.receipt(pin, observed), f"PURRMINAL_WINDOW_OK sha={pin} "
                         "client=880x580>688x468>880x580 child_cells=100x34>76x27>100x34 close=0")
        self.assertEqual(sim.moves, [(1, 15, sim.small_outer), (2, 20, sim.outer)])
        self.assertTrue(sim.closed)
        sim.proc.wait.assert_called_once_with(timeout=10)

    def test_receipt_rejects_incomplete_or_bootstrap_triples(self):
        good = ((98, 32), (72, 24), (98, 32))
        for bad in ((good[0], good[1]), (good[0], good[1], (97, 32)),
                    (good[0], (98, 24), good[2]), ((0, 1),) * 3,
                    ((65536, 32), good[1], (65536, 32))):
            with self.subTest(bad=bad), self.assertRaises(probe.Failure):
                probe.receipt("a" * 40, (bad, good))
        with self.assertRaises(probe.Failure):
            probe.receipt("a" * 40, (good, (probe.BOOT_GRID, (65, 18), probe.BOOT_GRID)))
        with self.assertRaises(probe.Failure):
            probe.receipt("not a pin", (good, good))

    def test_incomplete_or_inconsistent_geometry_never_earns_a_receipt(self):
        for mode, moves in (("missing", 0), ("only bootstrap", 0), ("stale", 0), ("oscillating", 0),
                            ("early exit", 0), ("other child", 1), ("truncate", 1), ("grid fixed", 1),
                            ("no client resize", 1), ("reuse old stage", 1), ("replaced", 1),
                            ("no client restore", 2), ("no grid restore", 2)):
            with self.subTest(mode=mode):
                sim = Scenario(mode)
                with self.assertRaises(probe.Failure):
                    sim.run()
                self.assertEqual(len(sim.moves), moves)
                self.assertFalse(sim.closed)

    def test_close_requires_unassisted_success(self):
        for mode, exception in (("close timeout", subprocess.TimeoutExpired), ("bad close code", probe.Failure)):
            with self.subTest(mode=mode):
                sim = Scenario(mode)
                with self.assertRaises(exception):
                    sim.run()
                self.assertTrue(sim.closed)

    def test_only_pid_matched_unowned_shown_root_gpui_window(self):
        row = [54, 54, True, True, True, "Zed::Window", "Purrminal"]
        self.assertTrue(probe.eligible(*row))
        row[-1] = "用户 — Purrminal"
        self.assertTrue(probe.eligible(*row))
        for n, wrong in ((0, 99), (2, False), (3, False), (4, False), (5, "ConsoleWindowClass"), (6, "Other")):
            denied = row.copy()
            denied[n] = wrong
            self.assertFalse(probe.eligible(*denied))
        def pid(hwnd, out):
            ctypes.cast(out, ctypes.POINTER(probe.w.DWORD))[0] = 99
            return 42
        api = probe.Win32.__new__(probe.Win32)
        api.pid, api.getpid = 54, pid
        # No class/title functions assigned: any foreign property read would raise.
        self.assertFalse(api.owned(1000))

    def test_ambiguous_window_and_failed_recheck_refuse_mutation(self):
        api = probe.Win32.__new__(probe.Win32)
        api.callback = lambda fn: fn
        def enumerate_(callback, _):
            return callback(7, 0) and callback(8, 0)
        api.enum, api.owned = enumerate_, lambda hwnd: True
        with self.assertRaises(probe.Failure):
            api.window()
        api.owned = lambda hwnd: False
        with self.assertRaises(probe.Failure):
            api.close(7)
        with self.assertRaises(probe.Failure):
            api.resize(7, (500, 400))

    def test_bounded_parser_checks_every_complete_row(self):
        def read(raw):
            path = mock.MagicMock()
            f = io.BytesIO(raw)
            path.__truediv__.return_value.open.return_value = f
            with mock.patch.object(probe.lifecycle, "ordinary", return_value=True):
                return probe.read_samples(path, 54)
        self.assertEqual(read(b"1 1 54 73 90 30\n2 1 54 "), [(1, 73, 1, (90, 30))])
        for bad in (b"0 1 54 73 80 24\n", b"1 2 54 73 80 24\n", b"1 1 54 54 80 24\n",
                    b"1 1 99 73 80 24\n", b"1 1 54 73 0 24\n", b"x\n1 1 54 73 80 24\n",
                    b"1 1 54 73 80 24\n2 1 54 74 80 24\n", b"1 1 54 73 80 24\n2 3 54 73 80 24\n",
                    b"1 1 54 73 80 24\n3 1 54 73 80 24\n", b"1" * (probe.LIMIT + 1)):
            with self.subTest(prefix=bad[:20]), self.assertRaises(probe.Failure):
                read(bad)

    def test_only_hosted_private_pilot_scope(self):
        env = dict(GITHUB_ACTIONS="true", RUNNER_OS="Windows", RUNNER_ENVIRONMENT="github-hosted",
                   GITHUB_EVENT_NAME="push", GITHUB_REPOSITORY="conefedu/purrminal",
                   GITHUB_REF="refs/heads/dot/named-split-readiness", GITHUB_JOB="native",
                   GITHUB_WORKFLOW_REF="conefedu/purrminal/.github/workflows/windows-preview-pilot.yml@refs/heads/dot/named-split-readiness",
                   GITHUB_SHA="1" * 40, GITHUB_WORKFLOW_SHA="1" * 40)
        with mock.patch.object(probe.sys, "platform", "win32"), mock.patch.object(probe.platform, "machine", return_value="AMD64"):
            self.assertTrue(probe.hosted(env))
            for name in env:
                self.assertFalse(probe.hosted({**env, name: "unrelated"}))


@unittest.skipUnless(os.name == "posix", "independent POSIX PTY fixture, not Windows evidence")
class ChildKernelMeasurement(unittest.TestCase):
    def test_real_pty_honors_stage_markers_and_reports_actual_grid(self):
        import fcntl
        import pty
        import struct
        import termios
        with tempfile.TemporaryDirectory(prefix="purrminal-win-window-") as temp:
            root = Path(temp).resolve()
            token = "5d" * 16
            (root / "live").write_text(token, encoding="ascii")
            master, slave = pty.openpty()
            def resize(cols, rows):
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
            proc = None
            try:
                resize(99, 31)
                proc = subprocess.Popen([sys.executable, "-I", "-B", str(Path(probe.__file__).resolve()),
                                         "--terminal-child", str(root)], stdin=slave, stdout=slave, stderr=slave,
                                        env={"PURRMINAL_QA_GRID": token, "PATH": os.defpath})
                for stage, grid in [(1, (99, 31)), (2, (66, 20)), (3, (99, 31))]:
                    resize(*grid)
                    if stage > 1:
                        (root / ("shrink" if stage == 2 else "restore")).touch()
                    def observed():
                        records = probe.read_samples(root, os.getpid())
                        return (len(records) >= 2 and
                                all(x[1:] == (proc.pid, stage, grid) for x in records[-2:]))
                    self.assertTrue(probe.wait(proc, f"POSIX driver {stage}", observed))
                (root / "live").unlink()
                self.assertEqual(proc.wait(timeout=5), 0)
            finally:
                if proc is not None and proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
                os.close(master)
                os.close(slave)


if __name__ == "__main__":
    unittest.main()
