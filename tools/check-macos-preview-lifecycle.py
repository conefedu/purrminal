#!/usr/bin/env python3
"""Portable lifecycle fixtures. Never run a Mach-O or claim a native install."""
from contextlib import redirect_stdout
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest import mock
import zipfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("mac_life", Path(__file__).with_name("macos-preview-lifecycle.py"))
life = importlib.util.module_from_spec(spec)
spec.loader.exec_module(life)
p = life.preview
A, B = "a" * 40, "b" * 40


def sha(data):
    return hashlib.sha256(data).hexdigest()


def source(commit, name):
    if commit not in (A, B):
        raise ValueError("unknown fixture commit")
    if name == "Cargo.toml":
        return b'[package]\nversion="0.1.0"\n'
    return f"fixture {commit} {name}\n".encode()


class Lifecycle(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.old = self.package(A)
        self.new = self.package(B)
        self.images = []
        self.copies = 0
        self.fault = None
        for patch in (mock.patch.object(p, "source", side_effect=source),
                      mock.patch.object(p, "pin", side_effect=lambda c: source(c, "Cargo.toml")),
                      mock.patch.object(life, "native", side_effect=self.fake_native)):
            patch.start()
            self.addCleanup(patch.stop)

    def package(self, commit, image_commit=None):
        arch, cpu = p.TARGETS["arm64"]
        # Deliberately NOT runnable. ZIP verification uses real canonical members and hashes.
        data = struct.pack("<8I", 0xFEEDFACF, cpu, 0, 2, 0, 0, 0, 0) + (image_commit or commit).encode()
        files = {name: source(commit, original) for name, original in p.TEXT.items()}
        files.update({p.BIN: data, p.INFO: p.plistlib.dumps(p.plist("0.1.0")),
                      p.SEAL: b"synthetic seal", p.RECORD: json.dumps(dict(
                          repository=p.REPO, commit=commit, target=arch, version="0.1.0",
                          cargo_lock_sha256=sha(source(commit, "Cargo.lock")), executable_sha256=sha(data),
                          signature=p.LOCAL_SIGNATURE, channel="local-preview", sdk="15.5",
                          cargo="cargo 1.89.0",
                          rustc=f"rustc 1.89.0\nbinary: rustc\nhost: {arch}\nrelease: 1.89.0")).encode()})
        path = self.root / (commit[:6] + ".zip")
        with zipfile.ZipFile(path, "w") as z:
            for name, contents in files.items():
                entry = zipfile.ZipInfo(name)
                entry.create_system = 3
                entry.external_attr = (stat.S_IFREG | (0o755 if name == p.BIN else 0o644)) << 16
                z.writestr(entry, contents)
        return commit, path, sha(path.read_bytes())

    def fake_native(self, *args, env, check=True):
        home = Path(env["HOME"])
        self.assertTrue(home.is_relative_to(self.root))
        self.assertEqual(set(env), {"PATH", "LANG", "HOME", "TMPDIR"})
        app = home / "Applications" / p.APP
        cmd = args[0]
        if args[:3] == ("/usr/bin/ditto", "-x", "-k"):
            with zipfile.ZipFile(args[3]) as archive:
                for entry in archive.infolist():
                    path = args[4] / entry.filename
                    self.assertTrue(path.is_relative_to(self.root))
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(archive.read(entry))
                    path.chmod(stat.S_IMODE(entry.external_attr >> 16))
        elif cmd == "/usr/bin/ditto":
            self.assertEqual(args[2], app)
            self.assertFalse(app.exists())  # no merge with old install
            shutil.copytree(args[1], app)
            self.copies += 1
            if self.copies == 2:
                if self.fault == "extra":
                    (app / "stale").write_bytes(b"not part of package")
                elif self.fault == "symlink":
                    (app / "stale").symlink_to(home / "outside")
                elif self.fault == "wrong rollback":
                    (home.parent / "rollback" / p.BIN).write_bytes((app / life.EXE).read_bytes())
        elif cmd == "/usr/bin/codesign":
            self.assertEqual(args[1:], ("--verify", "--strict", app))
            if self.fault == "seal" and self.copies == 2:
                raise subprocess.CalledProcessError(1, args)
        elif cmd == app / life.EXE and args[1:] == ("--help",):
            self.images.append(cmd.read_bytes()[32:].decode())
            return subprocess.CompletedProcess(args, 0, "usage: purrminal --import-tabby-layout", "")
        elif cmd == app / life.EXE and args[1] == "--profile":
            self.assertFalse(check)
            state = home / "Library/Application Support/purrminal"
            rows = tomllib.loads((state / "config.toml").read_text())["profiles"]
            self.assertEqual([r["id"] for r in rows if r["name"] == args[2]],
                             ["local:fixture-a", "local:fixture-b"])
            if self.copies == 2:
                if self.fault in ("session", "config", "layout"):
                    path = next((state / "config.toml.named-layouts").iterdir()) if self.fault == "layout" else (
                        state / (self.fault + ".toml"))
                    path.write_bytes(b"unexpected rewrite")
                elif self.fault == "neighbor":
                    (home / "Applications/unrelated.txt").unlink()
                elif self.fault == "lookup":
                    return subprocess.CompletedProcess(args, 2, "", "Unknown profile")
            return subprocess.CompletedProcess(args, 2, "", f'More than one profile is named "{args[2]}"; use its ID.')
        else:
            raise AssertionError(f"unexpected mock command {args[0]}")
        return subprocess.CompletedProcess(args, 0, "", "")

    def exercise(self, old=None, new=None):
        with tempfile.TemporaryDirectory(dir=self.root) as run, redirect_stdout(io.StringIO()) as log:
            self.log = log
            life.exercise(Path(run), old or self.old, new or self.new)
            home = Path(run) / "Disposable Home"
            self.assertEqual(set((home / "Applications").iterdir()), {home / "Applications/unrelated.txt"})
            return log.getvalue()

    def test_installs_upgrades_rolls_back_actual_original_and_preserves_settings(self):
        output = self.exercise()
        self.assertEqual(self.images, [A, B, A])
        self.assertEqual(self.copies, 2)
        self.assertEqual(output.count("macOS lifecycle receipt:"), 4)
        for phrase in ("installed baseline " + A, "upgraded to candidate " + B, "rolled back to baseline " + A,
                       "removed private installation"):
            self.assertIn(phrase, output)

    def test_wrong_pin_or_hash_rejected_before_install(self):
        for bad, text in (((A, self.new[1], self.new[2]), "build record mismatch"),
                          ((B, self.new[1], "0" * 64), "ZIP SHA-256")):
            # Passing B's archive as the baseline with expected A proves the pin check.
            with self.subTest(text=text), self.assertRaisesRegex(ValueError, text):
                self.exercise(bad if bad[0] == A else self.old, self.new if bad[0] == A else bad)
            self.assertEqual(self.copies, 0)

    def test_rejects_same_pin_or_identical_images(self):
        with self.assertRaisesRegex(ValueError, "distinct reviewed commits"):
            self.exercise(new=self.old)
        with self.assertRaisesRegex(ValueError, "distinct signed executable"):
            self.exercise(new=self.package(B, image_commit=A))
        self.assertEqual(self.copies, 0)

    def test_wrong_or_contaminated_installed_bundle_cannot_pass(self):
        for bad in ("extra", "symlink", "wrong rollback", "seal"):
            self.fault, self.copies = bad, 0
            with self.subTest(bad=bad), self.assertRaises((ValueError, subprocess.CalledProcessError)):
                self.exercise()
            self.assertNotIn("removed private installation", self.log.getvalue())

    def test_private_config_lookup_and_all_fixture_data_are_required(self):
        for bad in ("config", "session", "layout", "lookup", "neighbor"):
            self.fault, self.copies = bad, 0
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.exercise()
            self.assertNotIn("upgraded to candidate", self.log.getvalue())

    def test_refuses_populated_workspace_without_mutation(self):
        path = self.root / "existing"
        path.mkdir()
        file = path / "user.txt"
        file.write_text("unchanged")
        with self.assertRaisesRegex(ValueError, "empty private workspace"):
            life.exercise(path, self.old, self.new)
        self.assertEqual(list(path.iterdir()), [file])
        self.assertEqual(file.read_text(), "unchanged")


if __name__ == "__main__":
    unittest.main()
