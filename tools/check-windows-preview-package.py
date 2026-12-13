#!/usr/bin/env python3
"""Exercise the Windows preview verifier CLI using a synthetic ZIP, not Windows."""
import hashlib
import runpy
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import warnings
import zipfile


ROOT = Path(__file__).resolve().parents[1]
CHECK = ROOT / "tools" / "verify-windows-preview.py"

IO_OLD = "ConPTY: 1 native startup/output and child-acknowledged input test passed; resize not tested"
IO = "ConPTY: native startup/output and child-acknowledged input test passed"
GEOMETRY = "ConPTY geometry: native child reported 80x16, 103x27, 43x9 with post-resize input"
STAGED = "Staged CLI: release EXE returned help and rejected an unknown profile with exit 2"
NO_GUI = "Interactive desktop and IME: not tested by this script"


def git(*args):
    return subprocess.check_output(["git", "-C", ROOT, *args])


def sha(data):
    return hashlib.sha256(data).hexdigest().upper()


def image(machine=0x8664, flags=2, magic=0x20B):
    # Only PE header identification is under test. This is not a runnable EXE.
    stub = b"MZ" + bytes(58) + struct.pack("<I", 0x80) + bytes(64)
    coff = struct.pack("<HHIIIHH", machine, 1, 0, 0, 0, 240, flags)
    return stub + b"PE\0\0" + coff + struct.pack("<H", magic) + bytes(238)


class PreviewChecks(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.commit = git("rev-parse", "HEAD").decode().strip()
        builder = git("cat-file", "blob", f"{cls.commit}:tools/build-windows-preview.ps1")
        # Emulate the receipt set for the actual pinned source. The separate
        # cross-generation tests below also exercise formats absent in this HEAD.
        cls.receipts = ([IO, GEOMETRY] if b"PURRMINAL_CONPTY_RESIZE_VERIFIED" in builder else [IO_OLD])
        if b"windows-preview-cli-smoke.ps1" in builder:
            cls.receipts.append(STAGED)
        cls.receipts.append(NO_GUI)
        members = (
            "LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.md", "THIRD_PARTY_LICENSES",
            "crates/purrminal-themes/README.md", "patches/LICENSE-GPUI-APACHE-2.0.txt",
            "patches/xattr-0.2.3/LICENSE-MIT", "patches/xattr-0.2.3/LICENSE-APACHE",
        )
        cls.source = {p: git("cat-file", "blob", f"{cls.commit}:{p}") for p in members}
        cls.source["windows-preview.md"] = git("cat-file", "blob", f"{cls.commit}:docs/windows-preview.md")

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name) / "preview.zip"
        self.files = dict(self.source)
        self.files["purrminal.exe"] = image()
        self.files["build-info.txt"] = self.metadata()

    def metadata(self, commit=None, target="x86_64-pc-windows-msvc", exe_hash=None, receipts=None):
        repo = "https://github.com/conefedu/purrminal"
        commit = commit or self.commit
        exe_hash = exe_hash or sha(self.files["purrminal.exe"])
        return (f"Repository: {repo}\r\nCommit: {commit}\r\nSource revision: {repo}/tree/{commit}\r\n"
                f"Target: {target}\r\nEXE SHA-256: {exe_hash}\r\n"
                + "\r\n".join(self.receipts if receipts is None else receipts)
                + "\r\nhost: x86_64-pc-windows-msvc\r\n").encode("utf-8")

    def run_check(self, error=None, archive_hash=None, duplicate=False, minimum="io", installed_exe=None,
                  portable_dir=None):
        with zipfile.ZipFile(self.path, "w", zipfile.ZIP_DEFLATED) as z:
            for name, data in self.files.items():
                z.writestr(name, data)
            if duplicate:
                with warnings.catch_warnings():
                    warnings.simplefilter("ignore", UserWarning)
                    z.writestr("build-info.txt", self.files["build-info.txt"])
        args = [sys.executable, CHECK, self.path, "--commit", self.commit,
                "--sha256", archive_hash or sha(self.path.read_bytes()), "--require-receipt", minimum]
        if installed_exe is not None:
            args.extend(["--installed-exe", str(installed_exe)])
        if portable_dir is not None:
            args.extend(["--portable-dir", str(portable_dir)])
        result = subprocess.run(args,
                                cwd=self.tmp.name, capture_output=True, text=True)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            self.assertNotIn("Installed EXE matches", result.stdout)
        else:
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("not a native run", result.stdout)
            self.assertEqual("Installed EXE matches" in result.stdout, installed_exe is not None)
        self.assertEqual("Portable directory matches" in result.stdout, not error and portable_dir is not None)
        self.assertEqual(list(self.path.parent.iterdir()), [self.path])

    def test_matching_bundle_with_lf_or_windows_checkout(self):
        self.run_check()
        for name in self.source:
            self.files[name] = self.files[name].replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
        self.run_check()

    def test_recipient_checks_an_existing_exe_without_running_or_replacing_it(self):
        with tempfile.TemporaryDirectory(prefix="Portable preview ") as folder:
            path = Path(folder) / "purrminal.exe"
            packed = self.files["purrminal.exe"]
            path.write_bytes(packed)
            self.run_check(installed_exe=path)
            self.assertEqual(path.read_bytes(), packed)
            # A same-sized EXE from a different preview still has a plausible PE header.
            for data in (packed[:-1] + b"X", packed[:-1]):
                with self.subTest(length=len(data)):
                    path.write_bytes(data)
                    self.run_check("installed EXE differs", installed_exe=path)
                    self.assertEqual(path.read_bytes(), data)
            self.assertEqual(list(Path(folder).iterdir()), [path])

    def test_missing_or_nonfile_install_and_archive_failure(self):
        with tempfile.TemporaryDirectory() as folder:
            missing = Path(folder) / "purrminal.exe"
            self.run_check("installed EXE is not a regular file", installed_exe=missing)
            self.run_check("installed EXE is not a regular file", installed_exe=Path(folder))
            # Never treat a matching local file as a substitute for a trusted ZIP.
            self.run_check("ZIP SHA-256", installed_exe=missing, archive_hash="0" * 64)
            self.assertEqual(list(Path(folder).iterdir()), [])

    def portable_copy(self):
        tmp = tempfile.TemporaryDirectory(prefix="Portable preview ")
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        for name, data in self.files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        return root

    def test_portable_copy_must_match_zip_even_after_exe_only_copy_passes(self):
        root = self.portable_copy()
        self.run_check(portable_dir=root)
        for name in ("windows-preview.md", "patches/xattr-0.2.3/LICENSE-MIT", "build-info.txt", "purrminal.exe"):
            with self.subTest(name=name):
                path = root / name
                original = path.read_bytes()
                stale = bytes([original[0] ^ 1]) + original[1:]
                path.write_bytes(stale)
                if name == "windows-preview.md":
                    self.run_check(installed_exe=root / "purrminal.exe")
                self.run_check(name + " differs", portable_dir=root)
                self.assertEqual(path.read_bytes(), stale)
                path.write_bytes(original)

    def test_portable_copy_requires_the_exact_directory_tree(self):
        root = self.portable_copy()
        (root / "patches/extra").mkdir()
        self.run_check("unexpected portable entry", portable_dir=root)
        (root / "patches/extra").rmdir()
        (root / "LICENSE-MIT").unlink()
        self.run_check("missing portable entry: LICENSE-MIT", portable_dir=root)
        (root / "LICENSE-MIT").mkdir()
        self.run_check("LICENSE-MIT is not a regular file", portable_dir=root)

    def test_portable_copy_checks_the_zip_before_accessing_local_files(self):
        absent = Path(self.tmp.name) / "missing"
        self.run_check("ZIP SHA-256", archive_hash="0" * 64, portable_dir=absent)
        self.files["windows-preview.md"] += b"changed"
        self.run_check("windows-preview.md differs", portable_dir=absent)
        self.files["windows-preview.md"] = self.source["windows-preview.md"]
        self.run_check("ordinary portable directory", portable_dir=absent)
        self.run_check("without parent traversal", portable_dir=absent / "..")

    def test_wrong_trusted_digest(self):
        self.run_check("ZIP SHA-256", archive_hash="0" * 64)

    def test_wrong_commit_and_target(self):
        self.files["build-info.txt"] = self.metadata(commit="a" * 40)
        self.run_check("field: Commit")
        self.files["build-info.txt"] = self.metadata(target="i686-pc-windows-msvc")
        self.run_check("field: Target")

    def test_required_fields_must_be_unambiguous(self):
        for key, extra in (("Repository", "repository: different"),
                           ("Commit", " Commit: " + "a" * 40),
                           ("Source revision", "Source revision : other"),
                           ("Target", "Target:i686-pc-windows-msvc"),
                           ("EXE SHA-256", " exe sha-256:\t" + "0" * 64)):
            with self.subTest(key=key):
                self.files["build-info.txt"] = self.metadata() + (extra + "\r\n").encode()
                self.run_check(f"field: {key}")

    def test_rust_host_must_match_the_native_windows_builder(self):
        native = b"host: x86_64-pc-windows-msvc\r\n"
        other = b"host: aarch64-pc-windows-msvc\r\n"
        for claim in (b"", b"host: \r\n", other, native * 2, native + other,
                      other + native, native + b" Host : i686-pc-windows-msvc\r\n"):
            with self.subTest(claim=claim):
                self.files["build-info.txt"] = self.metadata().replace(native, claim)
                self.run_check("field: host")

    def test_required_fields_keep_canonical_spelling_and_allow_other_metadata(self):
        self.files["build-info.txt"] = self.metadata().replace(b"Target: ", b"target: ")
        self.run_check("field: Target")
        self.files["build-info.txt"] = self.metadata() + b"FXC SHA-256: other\r\ncommit-hash: compiler\r\n"
        self.run_check()

    def test_missing_or_inconsistent_native_receipts(self):
        for record in self.receipts:
            with self.subTest(missing=record):
                self.files["build-info.txt"] = self.metadata(receipts=[r for r in self.receipts if r != record])
                self.run_check("native acceptance receipt")
            with self.subTest(duplicate=record):
                self.files["build-info.txt"] = self.metadata(receipts=self.receipts + [record])
                self.run_check("native acceptance receipt")
        self.files["build-info.txt"] = self.metadata(receipts=self.receipts + [" conpty GEOMETRY : GUI passed"])
        self.run_check("native acceptance receipt")

    def test_minimum_requested_evidence_at_real_pin(self):
        for level, marker in (("geometry", GEOMETRY), ("staged-cli", STAGED)):
            with self.subTest(level=level):
                self.run_check(None if marker in self.receipts else "does not provide", minimum=level)

    def test_recipient_keeps_old_and_new_receipt_formats_distinct(self):
        check = runpy.run_path(str(CHECK))["check_receipts"]
        for level, records in (("io", [IO_OLD, NO_GUI]), ("geometry", [IO, GEOMETRY, NO_GUI]),
                               ("staged-cli", [IO, GEOMETRY, STAGED, NO_GUI])):
            builder = "\n".join("    '" + r + "'" for r in records)
            self.assertEqual(check(builder, list(reversed(records)), level), level)
            for wrong in ([NO_GUI], [IO_OLD, NO_GUI, STAGED], records + ["Interactive desktop and IME: tested"]):
                with self.subTest(level=level, wrong=wrong), self.assertRaisesRegex(ValueError, "native acceptance receipt"):
                    check(builder, wrong, "io")
            if level != "staged-cli":
                with self.assertRaisesRegex(ValueError, "does not provide"):
                    check(builder, records, "staged-cli")
        with self.assertRaisesRegex(ValueError, "unrecognized acceptance format"):
            check("    'ConPTY: not checked'", ["ConPTY: not checked"], "io")

    def test_actual_image_does_not_match_manifest(self):
        self.files["purrminal.exe"] += b"changed exe contents"
        self.run_check("field: EXE SHA-256")

    def test_actual_image_has_wrong_format_or_architecture(self):
        for exe in (b"not an exe", image(machine=0x14C), image(flags=0x2002), image(magic=0x10B)):
            with self.subTest(exe=exe[:2]):
                self.files["purrminal.exe"] = exe
                self.files["build-info.txt"] = self.metadata()
                self.run_check("EXE header" if exe == b"not an exe" else "AMD64 PE32+")

    def test_source_text_must_match_pin(self):
        self.files["LICENSE-MIT"] += b"changed license text"
        self.run_check("LICENSE-MIT differs")

    def test_exact_members(self):
        self.run_check("ZIP member", duplicate=True)
        self.files["build.log"] = b"unintended local file"
        self.run_check("ZIP member")
        self.files.pop("build.log")
        self.files.pop("windows-preview.md")
        self.run_check("ZIP member")


if __name__ == "__main__":
    unittest.main()
