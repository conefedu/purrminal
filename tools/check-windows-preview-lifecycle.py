#!/usr/bin/env python3
"""Offline lifecycle tests using non-runnable PE fixtures; never launch the fixture images."""
import contextlib
import hashlib
import importlib.util
import io
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("life", Path(__file__).with_name("windows-preview-lifecycle.py"))
life = importlib.util.module_from_spec(spec)
spec.loader.exec_module(life)
preview = life.preview


def synthetic(commit, version):
    # Real texts and receipt spec from independent pinned git objects, not from an input ZIP.
    files = {k: preview.git("cat-file", "blob", f"{commit}:{p}") for k, p in preview.SOURCE_FILES.items()}
    stub = b"MZ" + bytes(58) + struct.pack("<I", 128) + bytes(64)
    coff = struct.pack("<HHIIIHH", 0x8664, 1, 0, 0, 0, 240, 2)
    image = stub + b"PE\0\0" + coff + struct.pack("<H", 0x20B) + bytes(238) + version
    files[life.EXE] = image
    records = [f"Repository: {preview.REPOSITORY}", f"Commit: {commit}",
               f"Source revision: {preview.REPOSITORY}/tree/{commit}", f"Target: {preview.TARGET}",
               "EXE SHA-256: " + hashlib.sha256(image).hexdigest(), *preview.FORMATS[-1][1],
               f"host: {preview.TARGET}"]
    files["build-info.txt"] = ("\r\n".join(records) + "\r\n").encode()
    return files


class Lifecycle(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.current = preview.git("rev-parse", "HEAD").decode().strip()
        if cls.current == life.BASELINE:
            raise ValueError("fixtures require distinct current and prior git revisions")
        cls.old_files = synthetic(life.BASELINE, b"old")
        cls.new_files = synthetic(cls.current, b"new")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.outer = Path(tmp.name)
        self.root = self.outer / "new-private-workspace"
        self.root.mkdir()
        self.old = self.package("old", life.BASELINE, self.old_files)
        self.new = self.package("new", self.current, self.new_files)
        self.calls = []
        self.messages = []

    def package(self, name, pin, files):
        path = self.outer / (name + ".zip")
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
            for key, data in files.items():
                z.writestr(key, data)
        return pin, path, hashlib.sha256(path.read_bytes()).hexdigest()

    def fake_cli(self, image, args, env):
        # Read and inspect the real installed image, never execute fixture bytes.
        self.assertEqual(image, self.root / "Disposable Home/AppData/Local/Programs/Purrminal Preview/purrminal.exe")
        self.assertNotIn("PURRMINAL_CONFIG", env)
        for key in ("APPDATA", "LOCALAPPDATA", "USERPROFILE", "TEMP", "PURRMINAL_SESSION"):
            self.assertTrue(Path(env[key]).is_relative_to(self.root))
        self.assertEqual(set(env), {"SystemRoot","WINDIR","ComSpec","PATH","HOME","USERPROFILE","APPDATA",
                                    "LOCALAPPDATA","TEMP","TMP","PURRMINAL_SESSION","PURRMINAL_NO_RESTORE"})
        self.calls.append((args[0], hashlib.sha256(image.read_bytes()).hexdigest()))
        if args == ["--help"]:
            return subprocess.CompletedProcess(args, 0, "usage: purrminal --import-tabby-layout\n", "")
        cfg = (Path(env["APPDATA"]) / "purrminal/config.toml").read_text()
        self.assertEqual(cfg.count(f'name = "{args[1]}"'), 2)
        return subprocess.CompletedProcess(args, 2, "", f'More than one profile is named "{args[1]}"; use its ID.\n')

    def run_life(self, *, old=None, new=None, invoke=None):
        life.exercise(self.root, old or self.old, new or self.new, self.outer / "fixture-system-root",
                      invoke=invoke or self.fake_cli, emit=self.messages.append)

    def test_successful_byte_exact_states_and_names(self):
        self.run_life()
        a,b = (hashlib.sha256(x[life.EXE]).hexdigest() for x in (self.old_files,self.new_files))
        self.assertEqual(self.calls, [(arg, sha) for sha in [a,b,a] for arg in ["--help", "--profile"]])
        self.assertEqual(len(self.messages), 4)
        self.assertIn(life.BASELINE, self.messages[0])
        self.assertIn(self.current, self.messages[1])
        self.assertIn(a, self.messages[2])
        self.assertIn("removed", self.messages[3])

    def test_same_pin_refused_before_staging(self):
        with self.assertRaisesRegex(ValueError, "distinct reviewed commits"):
            self.run_life(new=self.old)
        self.assertFalse(self.calls)

    def test_wrong_trusted_digest_refused(self):
        with self.assertRaisesRegex(ValueError, "ZIP SHA-256"):
            self.run_life(old=(*self.old[:2], "0"*64))
        self.assertFalse(self.calls)

    def test_swapped_pin_refused(self):
        with self.assertRaisesRegex(ValueError, "field: Commit"):
            self.run_life(old=(life.BASELINE, *self.new[1:]))
        self.assertFalse(self.calls)

    def test_reject_surplus_member_without_extracting(self):
        files = dict(self.new_files, **{"../outside.dat": b"unwanted"})
        with self.assertRaisesRegex(ValueError, "ZIP member"):
            self.run_life(new=self.package("bad", self.current, files))
        self.assertFalse((self.root / "candidate/outside.dat").exists())
        self.assertFalse(self.calls)

    def test_matching_executables_are_not_an_upgrade(self):
        files = dict(self.new_files)
        files[life.EXE] = self.old_files[life.EXE]
        files["build-info.txt"] = files["build-info.txt"].replace(
            hashlib.sha256(self.new_files[life.EXE]).hexdigest().encode(),
            hashlib.sha256(self.old_files[life.EXE]).hexdigest().encode())
        with self.assertRaisesRegex(ValueError, "distinct executable digests"):
            self.run_life(new=self.package("same", self.current, files))
        self.assertFalse(self.calls)

    def test_not_a_caller_selected_existing_directory(self):
        (self.root / "untouched").write_bytes(b"keep")
        with self.assertRaisesRegex(ValueError, "empty private workspace"):
            self.run_life()
        self.assertEqual((self.root / "untouched").read_bytes(), b"keep")

    def test_installed_cli_must_read_real_private_config(self):
        def wrong(image, args, env):
            result = self.fake_cli(image, args, env)
            if args[0] == "--profile":
                result.stderr = "Unknown profile.\n"
            return result
        with self.assertRaisesRegex(ValueError, "private APPDATA config"):
            self.run_life(invoke=wrong)
        self.assertFalse(self.messages)

    def test_receipt_rejects_each_mutation(self):
        def modify(key, image, env):
            roam = Path(env["APPDATA"]) / "purrminal"
            paths = {"config": roam/"config.toml", "session": Path(env["PURRMINAL_SESSION"]),
                     "layout": next((roam/"config.toml.named-layouts").iterdir()),
                     "neighbor": image.parent.parent/"unrelated.txt",
                     "installed notice": image.parent/"LICENSE-MIT",
                     "saved baseline": self.root/"rollback/Purrminal Preview/windows-preview.md"}
            paths[key].write_bytes(b"unexpected change")
        for key, message, checks_ok in [("config","config, named layouts or session",0),
                                        ("session","config, named layouts or session",0),
                                        ("layout","config, named layouts or session",0),
                                        ("neighbor","unrelated file",0),
                                        ("installed notice","installation changed",0),
                                        ("saved baseline","installed contents",2)]:
            with self.subTest(key=key):
                self.root = self.outer / ("private " + key)
                self.root.mkdir()
                self.calls.clear()
                self.messages.clear()
                def wrong(image, args, env):
                    result = self.fake_cli(image, args, env)
                    if args[0] == "--profile" and (key != "saved baseline" or len(self.calls) == 4):
                        modify(key, image, env)
                    return result
                with self.assertRaisesRegex(ValueError, message):
                    self.run_life(invoke=wrong)
                self.assertEqual(len(self.messages), checks_ok)

    def test_cli_is_windows_only_not_a_fixture_mode(self):
        if sys.platform != "win32":
            exe = Path(__file__).with_name("windows-preview-lifecycle.py")
            p = subprocess.run([sys.executable, "-B", exe, "--baseline-sha256", self.old[2],
                                "--candidate-sha256", self.new[2]], capture_output=True, text=True)
            self.assertNotEqual(p.returncode, 0)
            self.assertIn("requires native Windows x64", p.stderr)


if __name__ == "__main__":
    unittest.main()
